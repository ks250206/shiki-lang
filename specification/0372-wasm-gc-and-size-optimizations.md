# ADR 0372 — Smaller and faster Wasm GC modules

[Issue #652](https://github.com/ks250206/shiki-lang/issues/652), 2026-12-24.
Stage 2 emits smaller and faster modules for `--target wasm-gc`, `wasm` and
`wasip2`. Results, diagnostics with their positions, the order of effects and
the order of `defer` and `errdefer` do not change. This extends
[ADR 0279](0279-wasmgc-type-mapping-and-scalar-codegen.md),
[ADR 0283](0283-wasmgc-adt-array-and-closure-codegen.md) and
[ADR 0357](0357-wasm-compute-provider-policy.md). No ABI and no closure budget
changes.

## What already ran

All eight Core passes of
[compiler/core_opt.shiki](../compiler/core_opt.shiki) (`inline`, `tail-rec`,
`iterator-fusion`, `bounds-check-elim`, `const-fold`, `unreachable-blocks`,
`escape-analysis`, `dead-value-elim`) already ran for the three Wasm targets.
None of them was limited to Native. What only Native had is outside Core:

| Native only | On Wasm |
| --- | --- |
| Range facts of counted loops (`opt/bounds.rs`) | written again as `range-facts` |
| `rc-elision`, Slot and Header layout, liveness of ADR 0348 | not applicable: the engine collects garbage |
| Growing a unique array in place | needs a reference count. `array-growth` proves it instead |
| `tensor-fusion` | GPU Core only |

## Adopted

[compiler/wasm_opt.shiki](../compiler/wasm_opt.shiki) analyses verified Core.
The emitter uses the results. Four passes have a name in `SHIKI_OPT_DISABLE`.
Native, JavaScript and the interpreter accept these names and ignore them.
`all` disables them too, so `emit-wasmgc` keeps the raw output of ADR 0298.

**`array-growth`.** `xs.push(x)`, `xs[i] = x` and `s += t` copied the whole
array each time. Values that pass from one to the next in a loop, and never
live at the same time, now form a web with one buffer. A flag records whether
the web alone holds the buffer. The first operation copies, later ones write in
place, and spare room doubles. Any other use of the array gets one of
the exact length: the web gives it away and copies again before the next write. An
older value therefore never changes. The bounds check comes before the write,
so a handler sees the old array. Webs that a handler still reads are not
formed. The recursion depth of ADR 0283 is cached with the web instead of
scanning all items for each `push`. Every operation compares the cached depth
with the limit, also after a shallow item, because `Array.from_fn` may return
an array that is already too deep. The array is measured again before it stops
the program.

**`structured-control`.** Every edge between blocks went through a loop and a
`br_table`. The emitter now nests blocks and loops along the dominator tree
(Ramsey, *Beyond Relooper*, ICFP 2022). A function whose loops have more than
one entry keeps the dispatch loop. Protected blocks keep their `try_table`.

**`range-facts`.** A dominating comparison proves that `i + 1` or `i - 1`
cannot overflow, and that `xs[i]` is in range if `i` counts up from a constant
that is not negative and is compared with the length of the same array. Those
checks go. All others stay with their positions.

It also gives a limit to values that cannot be negative (#904): a literal, the
result of `&` with such a value, and `|`, `^`, `+` and `>>` of values with a
limit. The sum or difference of two values below 2^62 needs no check, so
`(a + b) & 0xffff_ffff` adds two masked words with one `i64.add`. A rotation
that became one `i32.rotl` (#901) is also a 32-bit word. A parameter
of a block counts as a 32-bit word if every edge passes one. Function
arguments, payloads, array elements and the state of a cleanup have no limit.
A mask of the sum itself proves nothing: `(Int.MAX + 1) & 0xffff_ffff` still
stops with SHK-R001 at the addition.

**`scalar-operands`.** Small literals are repeated instead of stored in locals.
Checked `+`, `-`, `*`, `/` and `%` with a constant need one comparison or none.
A product of two factors that fit in 32 bits skips the division of the
overflow check.

Three changes have no switch, because they only replace library or runtime
code:

- **Iterators.** A lazy iterator made one or two closures for each item and
  stage. In
  [compute_collections.shiki](../compiler/compute_collections.shiki) a stage is
  now one closure over a position, and the position is a plain value. A
  traversal makes no closure for an item. `scan` and `intersperse` still make
  one or two, because they hold a value of any type, and `flat_map` makes one
  for each outer item. The rest that `next()` leaves has the bound and the
  direction of the interpreter's rest: `zip` pulls its left side no further,
  and only a range or an array stays reversible. [ADR 0471](0471-closure-lifetime-library-inlining-and-pivot-scales.md)
  removes the budget of 65,536 closures.
- **Environment names of WASI.** Each module compared 13 names byte by byte in
  3,570 bytes of code. A loop of 233 bytes and a table of 287 bytes replace it.
- **Float printer of WASI.** Its 794 bytes are left out if nothing prints a
  float, like the exact decimal conversion before.

`filter(f).rposition(g)` counted from the length before the filter and
returned a wrong index since #643. It now collects the items first, like the
interpreter. `rposition` of a range or an array still starts at the end and
collects nothing.

## Measurements

"Before" is `36c9ab74`, "after" is this change. Windows 11, x86-64 with 24
cores, Wasmtime 53.0.0-dev, Node 24.24.0, 2026-12-24. Both compilers are
Stage 1 builds with the same profile, driven by the same CLI. The machine was
not reserved for the measurement, and most differences below 10% are noise.
Times are medians in milliseconds.

[`bench_wasm.py`](../scripts/bench_wasm.py) of #651, 20 processes per sample
and 5 builds, first all samples of one compiler and then of the other, case by
case. `compile` is `engineCompile`, `cold` is `coldUncached`:

| Case | Target | Bytes | gzip | build | compile | cold | first run | steady |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| hello | `wasm-gc` | 375 → 362 (-3%) | 316 → 306 | 45.81 → 38.91 | 0.478 → 0.549 | 62.38 → 61.86 | 0.225 → 0.226 | – |
| hello | `wasm` | 7,642 → 3,787 (-50%) | 2,260 → 1,666 | 46.74 → 40.38 | 20.29 → 20.18 | 19.14 → 19.06 | – | – |
| hello | `wasip2` | 12,960 → 9,105 (-30%) | 4,116 → 3,502 | 54.87 → 42.61 | 26.14 → 24.48 | 25.89 → 21.56 | – | – |
| numeric | `wasm-gc` | 1,403 → 972 (-31%) | 710 → 568 | 47.34 → 52.44 | 0.512 → 0.506 | 60.21 → 62.40 | 3.321 → 1.461 | 1.510 → 0.609 |
| numeric | `wasm` | 11,665 → 6,288 (-46%) | 3,028 → 2,220 | 50.96 → 59.81 | 20.07 → 20.14 | 22.66 → 19.97 | 1.599 → 0.705 | 1.580 → 0.660 |
| numeric | `wasip2` | 16,983 → 11,606 (-32%) | 4,881 → 4,065 | 55.97 → 55.36 | 22.88 → 23.80 | 24.83 → 23.37 | 1.622 → 0.764 | 1.583 → 0.670 |
| strings | `wasm-gc` | 8,230 → 7,074 (-14%) | 2,788 → 2,416 | 3009.97 → 3287.94 | 0.642 → 0.771 | 62.91 → 73.67 | 2.995 → 2.438 | 0.487 → 0.388 |
| strings | `wasm` | 29,708 → 20,612 (-31%) | 6,280 → 4,868 | 2958.15 → 3280.74 | 28.78 → 30.60 | 29.29 → 30.34 | 0.693 → 0.230 | 0.390 → 0.148 |
| strings | `wasip2` | 35,027 → 25,931 (-26%) | 8,153 → 6,745 | 2957.86 → 3186.91 | 31.04 → 34.65 | 32.19 → 32.19 | 0.713 → 0.202 | 0.402 → 0.128 |
| adt | `wasm-gc` | 11,618 → 9,138 (-21%) | 3,703 → 2,928 | 139.24 → 138.85 | 0.785 → 0.778 | 66.70 → 72.30 | 2.180 → 1.717 | 0.566 → 0.482 |
| adt | `wasm` | 39,897 → 29,916 (-25%) | 7,800 → 6,153 | 143.10 → 143.98 | 35.53 → 30.55 | 34.30 → 30.23 | 1.017 → 0.515 | 0.346 → 0.235 |
| adt | `wasip2` | 45,216 → 35,235 (-22%) | 9,835 → 8,037 | 151.00 → 150.56 | 38.13 → 34.97 | 39.28 → 35.10 | 0.700 → 0.702 | 0.346 → 0.239 |
| async_direct | `wasm` | 11,764 → 6,405 (-46%) | 2,965 → 2,151 | 53.38 → 48.74 | 21.88 → 17.51 | 23.45 → 16.76 | 1.740 → 0.724 | 1.757 → 0.724 |
| async_direct | `wasip2` | 17,082 → 11,723 (-31%) | 4,821 → 3,992 | 61.31 → 49.73 | 24.43 → 19.58 | 27.49 → 19.59 | 1.752 → 0.718 | 1.763 → 0.725 |
| http | `wasip2` | 27,012 → 22,697 (-16%) | 8,477 → 7,699 | 7429.31 → 7996.35 | 26.28 → 25.27 | 24.85 → 31.57 | 7.268 → 1.374 | 0.146 → 0.152 |

- `async_direct` and `http` have no Stage 2 module for the other targets.
  `async_tasks` uses the host generator on `wasm-gc` and does not change.
- The first request of `http` takes either about 1 ms or 13 to 25 ms with both
  compilers. The two medians fall on different sides, and nothing follows from
  them. Its steady time does not change.
- Compilation in the engine hardly changes for programs this small, because
  most of the time is the process start.
- **Builds that load the compute library take about 11% longer** (`strings`,
  five alternating builds: 2.57 s to 2.86 s). The iterator source is longer.
  The four passes cost nothing measurable: 2.87 s with all of them off.

Loops that the suite does not contain, 8 processes per compiler in alternating
order. Each program repeats `work` in one instance, so `chain` has only 200
items here: with 5,000 the old module reaches the closure limit after a few
calls, and the new one does not. `cold` is the whole Wasmtime process. The
review fixes changed only the size of `chain`, so its sizes and run times were
measured again, with 20 processes. All build times are from before the fixes:

| Program | Target | Bytes | gzip | build | cold | first run | steady |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| push | `wasm-gc` | 1,208 → 941 | 647 → 589 | 44.49 → 45.38 | – | 222.845 → 0.452 | 271.763 → 0.124 |
| push | `wasm` | 11,043 → 5,468 | 3,013 → 2,127 | 47.06 → 47.73 | 79.18 → 17.53 | – | – |
| append | `wasm-gc` | 821 → 792 | 549 → 540 | 49.85 → 50.72 | – | 88.174 → 0.912 | 25.337 → 0.359 |
| append | `wasm` | 8,837 → 4,602 | 2,597 → 1,945 | 44.55 → 43.60 | 38.35 → 20.35 | – | – |
| update | `wasm-gc` | 2,989 → 2,516 | 1,391 → 1,271 | 2779.61 → 3092.62 | – | 16.446 → 0.394 | 8.453 → 0.042 |
| update | `wasm` | 16,385 → 11,332 | 4,307 → 3,479 | 2890.98 → 3124.76 | 36.16 → 25.65 | – | – |
| chain | `wasm-gc` | 17,475 → 18,132 | 5,283 → 5,436 | 2618.00 → 2949.64 | – | 1.209 → 1.133 | 0.123 → 0.093 |
| chain | `wasm` | 51,404 → 47,076 | 10,135 → 9,546 | 2601.46 → 2889.33 | 28.08 → 27.18 | – | – |
| matrix | `wasm-gc` | 2,231 → 1,543 | 984 → 815 | 49.82 → 51.56 | – | 2.742 → 0.623 | 1.028 → 0.081 |
| matrix | `wasm` | 17,241 → 11,306 | 4,004 → 3,378 | 54.93 → 55.03 | 20.22 → 18.80 | – | – |

`push` appends 20,000 integers, `append` 20,000 pieces of text, `update` is a
sieve up to 5,000, `chain` is `map`, `filter`, `enumerate` and `fold`, and
`matrix` multiplies two 40 × 40 matrices. A program with 1,000,000
`push` calls takes 0.12 s on `wasm-gc` and 0.07 s on `wasm`, and more than 20 s
on both without `array-growth`.

Each pass alone. The numbers are bytes on `wasm-gc` / `wasm` and the steady
time on `wasm-gc`. `chain` has 5,000 items:

| Program | all on | no `array-growth` | no `structured-control` | no `range-facts` | no `scalar-operands` | none of the four |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| numeric | 972 / 6,288, 0.600 | 972 / 6,288, 0.607 | 1,090 / 6,406, 1.373 | 1,044 / 6,728, 0.618 | 1,207 / 7,259, 0.624 | 1,403 / 7,823, 1.481 |
| strings | 7,074 / 20,612, 0.232 | 6,292 / 19,830, 0.427 | 8,014 / 21,552, 0.303 | 7,774 / 25,410, 0.241 | 7,331 / 20,869, 0.236 | 8,230 / 25,866, 0.472 |
| adt | 9,138 / 29,916, 0.411 | 9,138 / 29,916, 0.412 | 10,551 / 31,329, 0.487 | 9,138 / 29,916, 0.414 | 10,206 / 34,643, 0.412 | 11,618 / 36,055, 0.510 |
| push | 941 / 5,468, 0.120 | 803 / 5,330, 258.279 | 1,079 / 5,606, 0.166 | 1,147 / 7,140, 0.119 | 987 / 5,514, 0.116 | 1,208 / 7,201, 259.996 |
| append | 792 / 4,602, 0.357 | 651 / 4,461, 18.669 | 874 / 4,684, 0.370 | 862 / 5,036, 0.358 | 804 / 4,614, 0.355 | 821 / 4,995, 18.724 |
| update | 2,516 / 11,332, 0.038 | 2,357 / 11,173, 6.974 | 2,941 / 11,757, 0.067 | 2,690 / 12,241, 0.036 | 2,537 / 11,353, 0.035 | 2,989 / 12,540, 6.492 |
| chain | 18,132 / 47,034, 1.239 | 17,928 / 46,830, 4.746 | 20,742 / 49,644, 1.461 | 18,734 / 49,893, 1.241 | 18,624 / 48,262, 1.227 | 21,667 / 53,562, 4.951 |
| matrix | 1,543 / 11,306, 0.082 | 1,429 / 11,192, 0.760 | 1,793 / 11,556, 0.231 | 1,830 / 13,056, 0.089 | 1,784 / 12,281, 0.095 | 2,231 / 14,191, 1.041 |

- `array-growth` makes a module larger, by 114 to 782 bytes in these programs.
  The time it saves is worth it. A program without such a loop does not change.
- `structured-control` gives most of the speed of scalar loops.
- `range-facts` and `scalar-operands` mostly save bytes. V8 removes some of
  these checks by itself.

## Dominated checks (#903)

2026-12-28. `buf[i + j] = buf[i + j] + x` reads the element once before the
right side, once in it, and then updates it. Each of the three compared the
index with the length, and the update also tested the ownership flag.

**`range-facts`** now gives one name to equal pure operations on equal values,
and one root to arrays of equal length. Core arrays never change, so only an
update keeps the root. A checked index proves every later access to the same
root and index that it dominates, and a checked addition or subtraction proves
its repetitions. A fact starts after its instruction. An exception can leave a
protected block before that, so a handler gets no fact from the block. A guard
`m <= n` proves an index of an array of `n + 1` items, and also `i <= n` if
`n` is the length minus a positive constant. The counter must not be negative:
the start and each step come from literals, lengths, squares, and checked sums
and products of such values. The addition that ends the loop keeps its overflow
check. The length of an array is known if `Array.filled` made it.

**`array-growth`** follows the ownership flag along all edges. An update drops
its test if the web holds the buffer alone on every path. The entry, a handler
and each use that takes the array out of the web share the buffer. The array of
`Array.filled` has no other holder, so its first update no longer copies it.
This needs the call and its switch in one block: a loop could repeat a later
switch and get the same array again.

| Checks in the loop function | Bounds | Ownership |
| --- | ---: | ---: |
| `dominated_matmul`, before → after | 10 → 6 | 3 → 0 |
| `dominated_sieve`, before → after | 8 → 3 | 3 → 0 |

`dominated_checks_leave_the_module` counts them. If another function made the
array, the first update in front of the sieve keeps one test, and each of the
two loops of the product has one in front of it.

## Loops over arrays

2026-12-29. In v0.14.1 the inner loops of a sieve and of a matrix product still
tested the ownership flag on each pass, checked each sum of an index twice, and
read a reference through `ref.as_non_null`.

**`array-growth`** takes the ownership before the first pass. A loop
qualifies if it takes the array as a parameter of its header, if each pass
reaches an update of the web, and if the header only reads the array and
compares two integers that are known before the loop. The emitter repeats that
comparison in front of the loop: `if test and not owned, copy the array`.
A loop that does not run copies nothing, so an array that is only passed
through keeps its buffer. The updates inside need no test. A copy that comes
before the first bounds check cannot be observed. A function that calls itself
in tail position keeps the tests, and so does the dispatch loop.

**`range-facts`** has two new facts:

- A value is not negative if a dominating comparison puts it above a value that
  is not negative. The counter of `while m <= n` in a sieve is one.
- A sum `a + b` of two values that are not negative can only overflow to a
  negative number. If the next check of the block is the bounds check of
  `xs[a + b]`, the addition needs no check of its own: the index is compared
  without a sign, and a negative one reports SHK-R001 at the addition instead
  of SHK-R007 at the index. Only literals, lengths and comparisons may stand
  between the two.

**Storage.** `Array[Bool]` holds an `i8` for each element instead of an `i32`.
A module that exchanges arrays with a component converts them, so no ABI
changes. The local variable of an owned buffer is nullable. `array.get` and
`array.set` accept it and stop on null by themselves, so `ref.as_non_null` is
left out. Raw output has neither change: it stays equal to the output of the
Rust emitter (ADR 0298).

The programs of blood-poc on Linux x86_64, v0.14.1 and this change, best of
several runs in milliseconds. All results are equal, and the modules are
slightly smaller:

| Kernel | `wasm-gc`, Node 24 | `wasm`, Wasmtime 51 |
| --- | ---: | ---: |
| sieve, 10,000,000 | 132.2 → 71.6 (-46%) | 260.6 → 124.7 (-52%) |
| matmul, 512 | 374.8 → 185.5 (-51%) | 851.6 → 447.3 (-47%) |
| quicksort, 1,000,000 | 138.5 → 138.3 | 209.8 → 204.5 (-3%) |
| nqueens, 13 | 53.0 → 52.9 | 72.6 → 72.8 |
| chacha20, 1 MiB | 187.4 → 187.4 | 247.7 → 250.0 |

Of what is left in the matrix product on `wasm-gc`, the canonical NaN of
ADR 0420 takes 18% and the bounds checks 16%. Both stay.

## Rows, record parameters and frames (#1145, #1149, #1154)

2026-12-30, planned for v0.14.3.

**Records of arrays.** Core splits a record that a loop carries into its fields,
so `g.data[i] += x` updates the array and not the record. A record that came in
as a parameter was left out, and so was a field such as `Array[Array[F64]]`.
Each write then copied the array. The function now reads the fields once at its
start. A parameter is a value of its own, so the caller never sees a write. The
Native route keeps the old rule.

**Rows.** `a[i][j] = v` updates the row and puts it back into `a`. `array-growth`
owned the outer array only, so each write copied a whole row. A web of nested
arrays now has one more local with a flag for each row. The flag says that this
web has copied the row and that nothing has read it since in a way that keeps a
reference. The first write copies the row and sets the flag. Later writes
change it in place. These clear the flag of one row: reading the row, unless
every use comes before the next write to a row, and storing another row at its
place. These clear all flags: every use of the whole array, a new array in the
web, and a copy of its rows into another array. Both bounds checks still come
before the write.

**Frames.** A function of at most 128 instructions that calls nothing, runs no
closure and is at most four calls away from a root cannot reach the call depth
limit or the end of the stack. It takes no frame. If it cannot trap either, its
call needs no site. The runtime of derivatives has the same treatment, and is
now known by its functions and not by their names.

**Smaller code.** A record or a variant without a field that nests has the depth
1 as a constant, without a check against the limit. `+` and `-` compute the sum
once and compare it. An argument is never null. A condition stays on the operand
stack. A value that is already in the right local is not copied, and a pattern
reads only the fields that its arm uses.

**`Map.insert`** returned the new map in an enum, because a value that nests too
deep is refused. The call now tests the value and calls the insertion itself.
The tree reads the height and the size of its subtrees in place. An insertion
takes one frame less than before. `Map.remove` never had a wrapper.

**JavaScript.** The legacy route called every method through one function that
tests the type of its receiver. Where the checker knows the type, the code now
calls the method itself. The receiver and the arguments are still evaluated
once and in order.

Medians of 5 to 9 alternating runs on Linux x86_64, `d818abb2` and this change.
All results are equal. The first group is time inside the program on Node, the
others are whole processes:

| Program | Before | After |
| --- | ---: | ---: |
| `wasm-gc`, `g.data[i] += x`, parameter, n = 1,000 | 266 ns per write | 2.1 ns |
| the same, n = 16,000 | 5,028 ns per write | 2.1 ns |
| `wasm-gc`, `a[i][j] += x`, n = 1,000 | 81 ns per write | 5.3 ns |
| the same, n = 16,000 | 276 ns per write | 5.7 ns |
| `wasm-gc`, `Map.insert` | 31.7 ms | 17.0 ms |
| `wasm-gc`, `Map.remove` | 28.2 ms | 18.4 ms |
| `wasm-gc`, sums, pairs and options of integers | 5.3 to 13.1 ms | 5.0 to 12.8 ms |
| `wasm`, parameter, n = 16,000 | 364 ms, 13,898 B | 5 ms, 13,147 B |
| `wasm`, rows | 410 ms, 19,288 B | 5 ms, 18,194 B |
| `wasm`, `Map` | 1,310 ms, 28,392 B | 534 ms, 26,064 B |
| `wasm`, small calls | 231 ms, 9,883 B | 189 ms, 8,229 B |
| `js`, sum of a small array | 238 ms | 175 ms |
| `js`, `Map.get` | 235 ms | 115 ms |
| `js`, `Array.get` and `Option` | 282 ms | 68 ms |

V8 already removed most of the redundant integer code by itself, so the integer
programs on `wasm-gc` stay within the noise.

## Rejected or deferred

- **Wasm SIMD: deferred.** V8, SpiderMonkey, JavaScriptCore and Wasmtime all
  run `v128`, so engines are no obstacle. The layout is: an array is a GC
  array, and no instruction loads a `v128` from one. An experiment ran
  `a * b + a` over 65,536 `F64` values 400 times:

  | Code | Node 22 | Wasmtime, whole process |
  | --- | ---: | ---: |
  | one value at a time | 10.99 ms | 73.1 ms |
  | lanes gathered from GC arrays | 13.30 ms | 46.0 ms |
  | `v128.load` from linear memory | 6.77 ms | 20.3 ms |

  Gathered lanes help one engine and harm the other, so they are no candidate.
  Linear memory helps both, but every array would need a copy or a second
  representation. Sums and products of `F64` may not be reordered at all. A
  later version for tensors in linear memory needs a scalar module for engines
  without SIMD: a module with an unknown instruction fails validation as a
  whole, so a check at run time inside the module is not possible.
- **Removing unreachable functions after Core: rejected.** Lowering already
  starts from `main`. An implementation removed 0 bytes from every program of
  the suite, so it was taken out again.
- **The call depth on `wasm-gc`: deferred.** Every call of a Shiki function
  asks the JavaScript host for the depth. A counter in the module would be
  faster, but it changes the host contract of ADR 0290. No time was measured.
- **The rest of the WASI runtime: deferred.** `hello` is still ten times larger
  than on `wasm-gc`, because it contains the writer, the diagnostics and the
  table of modules.
- **`wasm-opt` from Binaryen: rejected.** Builds must not need another tool.
  A later measurement (ADR 0466) with version 134 and `-O3` made matrix
  multiplication on `wasm-gc` 11% faster and the module 23% smaller. The other
  kernels stayed within 4%.

## Tests

[wasm_opt.rs](../crates/shiki-cli/tests/wasm_opt.rs) runs each program on the
three targets and compares every byte, the status and the diagnostic with the
interpreter. Five fixtures cover aliases of growing arrays, control flow with
trait objects, every iterator stage, the rests of `next()`, and views, equality
and special floats. They run with all passes, without each one, without the
four, and without any Core pass. 48 programs that stop with an error, and eight
generated programs that mix aliases, loops, early exits and `defer`, run with
and without the four. One test pushes shallow items to an array at the depth
limit of each target. Two tests keep an append loop of 1,000,000 items and a
traversal of 200,000 items possible.

`rows.shiki` and `leaves.shiki` cover rows, record parameters and functions
without a frame, with ten more programs that stop with an error. They keep a
copy of an array, a row or a record and print it after the write. Other tests
count the depth checks in the module, give 3,200,000 writes to arrays of 160,000
items a time limit, and insert a value at the depth limit.

Each run in `wasm_opt.rs` and `wasm_compute.rs` also checks its route record.
`--pipeline core` permits the Core emitter of the host, so a test fails if
Stage 2 handed the program over.
