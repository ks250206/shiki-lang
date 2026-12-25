# ADR 0375 — `extern "C"` output arrays, status codes and handles

Epic [#682](https://github.com/ks250206/shiki-lang/issues/682), issue
[#684](https://github.com/ks250206/shiki-lang/issues/684), 2026-12-24.
Extends [ADR 0350](0350-user-extern-c-ffi.md), which still decides linking,
library selection, symbol names and the trust in the host. A numeric C
library typically exports
`int f(const double *x, size_t n, double *out, size_t m)`. ADR 0350 allowed
two parameters and one scalar result, so no such function could be called.

## Declarations

The grammar does not change. The module `std.ffi` supplies two types.

```shiki
import std.ffi as ffi

extern "C" fn forces(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }

async fn run(x: Array[F64]) -> Result[Array[F64], String] effects { Async, Unsafe } {
  ffi.success(await forces(x, ffi.out(x.len()))?)
}
```

| Shiki | Policy | C | Rule |
| --- | --- | --- | --- |
| 0 to 8 parameters | `params` in order | up to 16 arguments | An array parameter takes two C arguments. |
| `ffi.CInt` | `CInt` | `int` | Parameter or result. A value outside 32 bits is an error and never truncated. |
| `ffi.Out[T]` with `T` = Int, F64, F32 or Bool | `Out[T]` | `T *`, `size_t` | Parameter only. The caller sets the exact length with `ffi.out(n)`. |
| Result `(R, Array[T1], ...)` | `"result": "R"` | `R` | Required if there is an `Out`. `R` is a scalar. One array follows for each `Out`, in the same order and with its element type. |

`Int`, `Bool`, `F32`, `F64` and input arrays keep the meaning of ADR 0350.
`ffi.int(n)` makes a `CInt` and its field `value` holds the `Int`. It is a
record because Stage 2 Core does not lower `newtype`. A C function that returns `int` leaves the
upper half of the 64-bit result register undefined, so declaring it as `Int`
would read garbage. `CInt` is not an array element.

`ffi.success` maps status 0 to `Ok` of the arrays and any other status to
`Err("C status N")`. It is an ordinary Shiki function of one argument, the
pair `(CInt, T)`. The result of a call with one `Out` has this shape. With
several outputs, take the result apart and pack the arrays again:

```shiki
let (status, energy, force) = await evaluate(x, ffi.out(1), ffi.out(n))?
let (energy, force) = ffi.success((status, (energy, force)))?
```

The call itself does not interpret the status, because conventions differ
between libraries.

## Memory

* An output array is allocated by the caller of the C function, with exactly
  the requested length, and is filled with zero before the call. Elements
  that C does not write are 0, 0.0 or `false`. Uninitialized memory is never
  visible to C or to Shiki.
* C receives a copy of each input. A library that casts `const` away can
  damage only this copy.
* A length of zero passes a pointer that C must not dereference.
* C must not retain a pointer, and must write only within the length. The
  host cannot check either.
* A `Bool` output with a byte other than 0 or 1 fails the call before a
  `Bool` is constructed.
* All arrays of a call are released on every path: success, an invalid
  value, a missing library and the cancellation of the surrounding task.

## Cancellation

A running C function cannot be interrupted, and awaiting an `extern "C"`
call is not a cancellation point on either route. If a deadline passes, or
a sibling task wins, while C runs, the caller still receives the result. The
functions of `std.ffi` are not cancellation points either. Cancellation takes
effect at the next loop iteration, call of another function or closure, or
`await` of another operation. Consecutive C calls therefore all run.
`Task.timeout` still answers `Err("timeout")` when such a block ends after
its deadline.

Native Core only checks at those places. The interpreter normally checks
before every expression under a deadline, and suspends this check from the
return of a C call to the next of those places.

## Policy and errors

`array_limit` is an optional member of a `c_functions` grant. It bounds the
elements of each input and output array of that function.

```json
{"c_functions": {"forces": {
  "library": "forces.so", "params": ["Array[F64]", "Out[F64]"], "result": "CInt",
  "array_limit": 1000000
}}}
```

The default stays 65,536. The accepted range is 1 to 16,777,216 (2^24, or
128 MiB of `F64`). The bound applies to one array, so a call with eight
arrays can use eight times as much. Another value makes the policy invalid:
`SHK-I005` for `shiki run` and `shiki build`, `SHK-R006` for an executable.
A static build reads the limit from the policy of the run, not of the build.

Both routes report the first applicable error as `Err(String)`, in this
order. Nothing is allocated or loaded before step 5.

1. `permission denied: C.name`
2. `C signature does not match the host grant`
3. For the first invalid argument: `C output length cannot be negative` or
   `C int argument out of range`
4. `C array exceeds N elements`
5. Library and symbol errors of ADR 0350
6. After the call, `invalid C Bool result`

An invalid declaration is `SHK-T011` at its name.

## Implementation

The Stage 0 seed is frozen ([ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)). Its
parser accepts these declarations, but its checker allows two parameters.
Before the check, `c_import::prepare` gives a declaration an ordinary body
that fits any result. The seed then checks names, effects and calls, and
`Checked::c_import_errors` checks the C signature afterwards. The evaluator
recognizes the body and calls the host, so the body never runs. `inspect`
and the REPL use the frozen checker directly and add the same C check.
`compiler/infer.shiki` applies the same rule directly.

| | Interpreter | Native Core |
| --- | --- | --- |
| Call | A Cranelift trampoline for each grant, compiled at the first call. It applies the C calling convention of the platform, including the packed stack arguments of arm64 macOS. | A generated C function with the exact prototype for each declaration, as in ADR 0350 |
| Input array | 1 copy into contiguous storage | 1 copy into contiguous storage |
| Output array | No copy for Int, F64 and F32. C writes the storage of the result. Bool is widened once. | No copy. C writes the storage of the result. |

A round trip of `forces` with 3,000 `F64` elements therefore copies 24,000
bytes once, for the input, on both routes. The times below include
`ffi.success`, the zero fill and the C loop. They are medians of 7 runs with
2,000 calls each on an Apple M4 Max under a background load of about 6
(2026-12-24).

| Elements | Interpreter | Native, contiguous input | Native, input from `Array.filled` |
| ---: | ---: | ---: | ---: |
| 1 | 2.1 µs | 0.46 µs | 0.42 µs |
| 3,000 | 3.4 µs | 1.3 µs | 9.0 µs |
| 30,000 | 10.9 µs | 9.1 µs | 87.5 µs |

The native runtime copies a contiguous array with `memcpy`. Every output of
a C call is contiguous, so a time-stepping loop stays on this path.
`Array.filled` builds a general array, which is read element by element.
It is still one copy.

## Handles

There is no handle type, and nothing is released without being asked. A C
object such as `struct potential *` is an `Int` that the program releases
with `defer`.

```shiki
let handle = ffi.success(await potential_new(k, ffi.out(1))?)?
let p = handle[0]
defer { let _ = await potential_free(p) }
```

An `extern "C"` call never suspends, so Core lowering accepts its `await` in
a cleanup, where it rejects one that can suspend. Once the `defer` is
registered, the release runs exactly once on both routes: at the end of the
block, after `?` and when `Task.timeout` cancels the task.

The `defer` always registers if the function that registers it also awaits
the constructor, and only `?`, `match`, indexing and functions of `std.ffi`
stand between the two, as above. This holds even if the deadline passes
inside a slow constructor, because none of these is a cancellation point.
The tests count the live C objects in all of these cases, with a constructor
of 20 ms under a deadline of 5 ms. There is no such guarantee in these cases,
where a cancellation can leak the object:

* A call of another function, a loop or an `await` of anything but an
  `extern "C"` call stands between the constructor and the `defer`.
* The constructor is itself the task of `Task.timeout`, `Task.join` or a
  similar operation, which discards a late result.
* An `async` helper creates the object and returns it. A cancellation while
  the helper runs can discard its result. Create such an object outside the
  scope of a deadline.

To pass an object out of the function that creates it, wrap the
`Int` in a user-defined `affine struct` with a consuming `close`. The type
checker then rejects a second release.

The boundary of Stage 2 is **automatic** release, which
[#684](https://github.com/ks250206/shiki-lang/issues/684) asked for only if
it fits:

* An affine value may be used at most once. The compiler accepts a program
  that never uses it, and generates no code when it goes out of scope. An
  `affine struct` that is never closed leaks until the process ends.
* Reading an affine variable moves it, and an `extern "C"` parameter cannot
  be `local`. An evaluation cannot borrow an affine handle. The program has
  to unpack and repack it.
* A grant approves each symbol on its own. It cannot state that
  `potential_free` belongs to `potential_new`, so the host does not check
  the pairing. An `Int` that is not a live pointer is undefined behavior in
  C, as is every other false input to a trusted library.

The three leaks above have the same cause: between the constructor and
the `defer`, only the program knows about the object. Automatic release
closes that window. It needs a runtime object with a finalizer for its last
reference, including in the frame of a cancelled task, and a grant that
pairs `init` with `destroy`. Both change the private runtime ABI and the
frozen checker. This is left to a later decision.

## Outside this decision

Callbacks from C into Shiki, structs by value, strings, `void` results,
variadic functions, in-place arrays, `Array[CInt]` and other element types.
Wrap a `void` function in C and return 0. Wasm, JavaScript, JIT and GPU
targets still reject `extern "C"` calls, as in ADR 0350.

## Tests

`cargo test -p shiki-cli --test selfhost_user_c -- --test-threads=1`. The
module `outputs` runs one set of programs with one set of expected lines on
the interpreter, on a dynamic native build and on a static native build. It
covers eight scalars of mixed width, narrow scalars on the packed stack of
arm64 macOS, sixteen C arguments, zero lengths,
length mismatches, invalid and over-limit lengths, missing and different
grants, input immutability, zero-filled outputs, status codes, the
release of C objects, cancellation during a slow constructor and a slow
cleanup, and balanced allocation counts.
