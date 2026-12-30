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
- For calls that remain after inlining, the native backend replaces the body of an `F64`, `Int`, `I64` or `Bool`
  kernel with a call to `shiki_rt_simd` in the C runtime (`simd.c`). The C
  runtime reads packed arrays in place and writes a packed result, in loops
  that the C compiler vectorizes (SSE2 on x86-64, NEON on arm64). It hands
  integer overflow, bounds failures and other layouts back to the Shiki body.
  See the addendum on dense kernels below.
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

In this original implementation each lane operation allocated its result. With 4 lanes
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

## Addendum — Dense kernels shared with Tensor (#613)

`crates/shiki-rt/c/dense.c` holds the contiguous `F64` loops that the native
Tensor kernels (`collections.c`) and `Simd[F64, N]` (`simd.c`) both use. The
language, Runtime ABI 3 and Slot ABI 3 do not change, and every result keeps
the bits it had before. No BLAS, `-m` flag or CPU detection is needed.

### When each path applies

| Path | Condition | Otherwise |
| --- | --- | --- |
| Read in place | The operand is stored as `F64` lanes. A view starts at its own pointer. Any 8-byte alignment works | 256 lanes at a time are widened from `F32` or Slots into a 2 KiB stack buffer. A scalar operand is broadcast into it |
| Transpose in 8 × 8 tiles | `F64` to `F64`, or `F32` lanes to `F32` or `F64` | An indexed loop over single lanes |
| Matmul register block | 4 × 8 cells on arm64 and AVX, 2 × 4 on other targets | Partial blocks at the last rows and columns use a scalar loop in the same order |
| Matmul operands in place | `F64` lanes | One panel of 8 (or 4) columns of the right operand, and up to 32 rows of the left one, are widened |
| Vector types | GCC or Clang with `__AVX__` (4 lanes), `__aarch64__` or `__SSE2__` (2 lanes) | C99 loops: MSVC, other CPUs, or `-DSHIKI_RT_DISABLE_SIMD` |
| `Simd` lane moves | `Int`, `Bool` and `F64` lanes in the same packed layout | The previous Slot path. An `F64` with an autodiff tape index stays a Slot |
| `Simd` store in place | The array is unique, starts at its allocation, has the same layout and is not the source | A new packed array |

### What must not change

- **Order.** Vector lanes hold independent results: one element, or one matmul
  cell. A `sum`, `mean`, `max`, `reduce_*` or matmul cell is one chain in index
  order. No reduction is split, and no multiply-add is fused.
- **`max`.** `Tensor.max` starts from `-inf` and does `if (z >= x) x = z;` for
  each lane, exactly as the interpreter (`tensor.rs`), JS and WASI. Quiet and
  signaling NaNs are skipped, so an empty or all-NaN Tensor gives `-inf`. The
  last of equal values stays: `[+0.0, -0.0]` gives `-0.0` and `[-0.0, +0.0]`
  gives `+0.0`. C `fmax` is not used, because it leaves the sign of a zero and
  the result for a signaling NaN to the library, compiler and CPU.
- **NaN.** C lets a compiler swap the operands of `+` and `*`, which changes the
  payload when both are NaN. The kernels select it explicitly, as the hardware
  does: x86-64 keeps the left NaN, arm64 prefers a signaling one. A `sum` or
  `mean` chain or a matmul cell that is NaN is computed again in source order. `F32` storage and `Simd` still
  write the canonical NaN.
- **Integers.** `Int` addition and subtraction collect the overflow sign over a
  chunk. If any lane overflows, the partial result is freed and the Shiki body
  runs from lane 0, so the first failing lane and its position are the same.
- **Effective types.** `F64` lanes are `double` and `F32` lanes are `float` in
  every C reader and writer, so strict aliasing holds without a compiler
  extension. A Slot word is `int64_t` and crosses through a `double` object
  (`wide_word`, `put_wide_word`), because `memcpy` straight from the word would
  give allocated memory the type `int64_t` (C99 6.5p6).
- **Counters.** A store counts the lanes it copies from arrays in `copy_bytes`,
  also when it widens them. The destination lanes that it keeps while the array
  is still shared are also `cow_bytes`, and add one to `cow_count`. A unique
  array counts no copy on write, in place or widened.
- **`F32` range.** Storing a finite `F64` beyond the `F32` range relies on IEEE 754
  conversion (C99 Annex F), which gives an infinity.
- **Autodiff.** With an active tape, the native Tensor kernels still decline
  the operation as before. The gradient and HVP code is not touched. The
  interpreter has its own blocked matmul in Rust and shares no code with C.

### Checks

`crates/shiki-rt/tests/dense.c` compares each kernel with a lane-by-lane
reference: lengths 0 to 513 around the vector and chunk sizes, four storage
layouts including an offset view, non-square products and partial tiles,
cancellation, `±0.0`, infinities, subnormals, quiet and signaling NaN, and an
overflow at each lane position. `abi_boundaries.rs` builds it plain, with `-O3`
and with ASan and UBSan, each with and without `SHIKI_RT_DISABLE_SIMD`, and
requires the same digest from all of them. TypeSanitizer (LLVM 22) reports no
access to a lane through another type, with or without the vector code. Results
are only compared within one architecture, because the choice between two NaNs
belongs to the CPU.

### Measurements

Base `0cb8727`, Apple M4 Max, macOS 27.2.0, Apple Clang 21, Rust release CLI.
The machine was shared with other work. `python3 scripts/bench_tensor.py --cli
<new> --baseline <base> --runs 5` gives the median process time minus the same
program with zero iterations. Every program took the `core` route and printed the
same output with both versions. No case copies a buffer (`copy_bytes` is 0).

| Tensor case (`F64` unless noted) | Base µs | New µs | Ratio | New rate |
| --- | ---: | ---: | ---: | ---: |
| `x + b`, 256² | 368.1 | 16.7 | 22.1 | 94 GB/s |
| `x + b`, 256², `F32` | 613.8 | 27.4 | 22.4 | 29 GB/s |
| `(a * b).sum()`, 65,536 | 543.7 | 55.4 | 9.8 | 2,368 MFLOPS |
| `sum`, `mean` and `max`, 256² | 480.3 | 106.5 | 4.5 | 1,846 MFLOPS |
| Five elementwise operations and `sum`, 256² | 1,806.6 | 117.2 | 15.4 | 3,355 MFLOPS |
| The same, 4 × 4 | 0.720 | 0.385 | 1.9 | 249 MFLOPS |
| Transpose, 1000² | 3,422.8 | 306.4 | 11.2 | 52 GB/s |
| Matmul 32³ and `sum` | 184.0 | 2.13 | 86 | 31,256 MFLOPS |
| Matmul 129 × 65 × 33 and `max` | 1,607.6 | 28.2 | 57 | 19,768 MFLOPS |
| Matmul 256³ and `max` | 97,008 | 1,068 | 91 | 31,472 MFLOPS |
| Matmul 256³ and `max`, `F32` | 97,157 | 1,146 | 85 | 29,332 MFLOPS |
| Hand-written array loop | 163.8 | 174.1 | 0.94 | same machine code |

The 32³ product adds only about 1 ms to a process, so its row is not precise:
other runs gave 3.5 to 6.1 µs. The kernel alone takes 2.5 µs, against 185 µs.

`benchmarks/simd`, time inside `main`, median of 11 alternating runs:

| Program | Base ms | New ms | Ratio |
| --- | ---: | ---: | ---: |
| `dot_scalar` | 19.7 | 20.0 | 0.98 |
| `dot_simd_f64x4` | 499.2 | 428.1 | 1.17 |
| `dot_simd_f64x8` | 306.3 | 217.5 | 1.41 |
| `dot_simd_f64x16` | 210.6 | 108.5 | 1.94 |
| `dot_simd_f64x64` | 148.5 | 30.9 | 4.81 |
| `dot_simd_f32x8` | 823.9 | 747.9 | 1.10 |

In this version each `Simd` operation still allocated its result. On this machine the scalar
loop, whose products the code generator already vectorizes, stays the fastest.

Hand-written loops are not changed. For `dot_scalar` and the `Core` forms of
`benchmarks/arrays` (`matmul`, `diffusion`, `poisson`) both versions generate
identical program code, and the fastest runs differ by at most 2%. The unmodified
`benchmarks/arrays` programs take the bundled-runtime route and never reach these
kernels.

Kernel alone, 256², fastest of 30 runs, in µs. "No vectorizer" adds
`-fno-vectorize -fno-slp-vectorize` to the scalar build:

| Kernel | Base | Clang SIMD | Clang scalar | No vectorizer | GCC 16 SIMD | GCC 16 scalar |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| add | 361.9 | 14.7 | 14.7 | 25.2 | 11.1 | 11.3 |
| sqrt | 187.9 | 16.6 | 16.6 | 32.9 | 16.6 | 34.0 |
| transpose | 204.0 | 19.5 | 18.9 | 18.8 | 18.5 | 18.6 |
| matmul 256³ | 95,777 | 1,204 | 1,207 | 2,542 | 1,113 | 1,060 |
| sum | 169.8 | 38.2 | 38.2 | 38.5 | 38.3 | 38.8 |
| max | 171.7 | 33.3 | 33.4 | 32.4 | 33.5 | 33.0 |

Most of the gain comes from reading lanes directly and from blocking. On arm64
the compilers vectorize the portable loops as well as the explicit block. The
vector types stay for `sqrt`, which GCC keeps scalar because of `errno`, and for
the x86-64 matmul block, which GCC leaves scalar. The latter was read from the
assembly, not timed on x86-64 hardware.

Costs: the C runtime takes 1.08 s instead of 0.92 s to compile (it is cached),
and a native executable grows by about 17 KB. `copy_bytes` of the `Simd`
programs is now 65,536,000 for every lane count. Packed loads are counted, but
the former 48-byte Slot writes were not, so the counter rises although less
memory moves.

Rejected: packing the `F64` right operand (no gain up to 512³, slower for one
column), transpose tiles of 4, 16 and 32, chunks of 64 and 1,024 lanes, register
blocks 4 × 4, 6 × 8, 2 × 8 and 8 × 4, and splitting `max` into independent
chains. The last is 4 times faster, but it can change the sign of zero and the
NaN result.

## Fixed-width lowering (#1056)

For 2, 4, 8 and 16 lanes, the host generates ordered array literals for
loads, splats, iota, arithmetic, comparisons, masks and select. Operands
are still evaluated once. Reductions start at lane zero and update the
accumulator in lane order. FMA retains separate multiply and add rounding.
The other widths keep their loops.

Native can inline the specialized kernels within a bounded budget. It
replaces nonescaping F64, Int and Bool arrays with scalar values, including
loop-carried parameters, when every projection uses a known in-range
index. A whole connected group of parameters keeps its array representation
if any input is unknown, the widths differ, or a value escapes. Reads from
the original input remain checked. Stores keep their ordered bounds checks
and copy-on-write behavior. The direct WASI snapshot uses the same helpers
and preserves written source sites. The positions *inside* the generated
`<simd>` file depend on the generated code.

Core JS enables its numeric runtime for SIMD, including the input
conversion in the dot product. Previously this program fell back to
the legacy evaluator. Small scalar literals in specialized JS kernels
use ordinary arrays with aggregate depth tracking.

### Dot product measurements

The earlier timings above describe the original implementations. For
this comparison use `benchmarks/simd/dot_simd_f64x4.shiki` with both
input lengths changed from 4,096 to 1,024, keeping 2,000 repetitions.
Each target printed `4090875`. The table gives median process wall time
over three runs on Linux x86-64 (Ryzen 7 8745H) including startup and input
generation, excluding compilation. The baseline was `c90b9dfd`. JS and
WasmGC used Node, WASI used Wasmtime.

| Target | Before (ms) | After (ms) |
|---|---:|---:|
| Native | 141.91 | 5.88 |
| WasmGC | 109.50 | 68.88 |
| WASI | 78.41 | 28.18 |
| JS | 8,960.30 | 769.57 |

Native counts from separate runs with `SHIKI_NATIVE_COUNTS=full` follow.

| Counter | Before | After |
|---|---:|---:|
| Allocations | 1,540,004 | 4 |
| Frees | 1,540,004 | 4 |
| malloc | 3,078,007 | 7 |
| realloc | 4,028 | 28 |
| Frames | 1,540,001 | 2,001 |
| Bytes copied | 32,768,000 | 0 |

With zero repetitions the two input builders alone made 28 reallocations.
With the same 1,024 values per input supplied as literals, the full
2,000 repetitions went from 4,000 reallocations to zero and from
1,540,002 allocations to two.
