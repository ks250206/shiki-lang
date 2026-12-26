# 0282 — Core IR iterator fusion and bounds-check elimination

> [ADR 0415](0415-native-loop-optimizations.md) extends the bounds proofs to updates, multiple arrays and UTF-8 byte reads in native code.

- Proposed for [#480](https://github.com/ks250206/shiki-lang/issues/480), [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 2b, 2026-12-19
- Builds on [sequences](0268-core-arrays-strings-and-views.md) and the [verified pass manager](0276-core-ir-pass-manager-const-fold-and-dce.md).

## Evaluation boundaries

At the base revision, Core lowered integer range loops and indexing. Direct array iteration, iterator values and folds had no general Core lowering. The checker provides `map` and `filter` on lazy iterators with pure callbacks. An explicit `collect()` establishes the eager boundary needed for this experiment.

For an array or slice, HIR represents `a.iter().map(f).collect()` and its filter counterpart as terminal sequence operations. Evaluate the source and callback once, in that order. Core carries an offset and the collected prefix as block parameters, tests the offset against the source length, reads the element and calls the closure. A rejected element carries the old prefix, bypassing Push. These loops use existing v1 operations. A lazy chain with several stages before one collect, a bare iterator, a fold or a non-range iterable retains the prior fallback. Introducing a collect there could change the first failure or evaluate an unwanted suffix.

## Fusion proof

The first pass recognizes a canonical map feeding a map or filter. It checks the producer's zero, unit step, strict length guard, back edge, exact instructions, predecessors and use counts. The intermediate prefix is used only by its Push and the consumer's Length and Index. The bridge begins with the second closure's environment and closure. The producer and bridge have no unwind handlers. Both closures must resolve statically to a single block returning normally, with an empty effect row, no unwind and only Total operations. This excludes all calls (including recursion), loops, trap exits, checked arithmetic, allocation and effects. Filter producers are outside this proof because their offsets need not correspond to input offsets.

For each offset k, the prefix after k iterations contains precisely f(a[0]) through f(a[k−1]). Replace the consumer's length by the source length and its indexed read by a source read followed by f, preserving the mapped value's type and all downstream uses. Bypass the first loop, drop its empty allocation and remove its dead producer blocks before verification. All six matched loop blocks must be reachable from entry and pairwise distinct, and because the fused consumer body executes two calls per element, fusion operates pairwise on canonical two-stage boundaries (`map -> map -> filter` fuses one pair). This reorders only independent, total callback evaluations. Resource allocations follow ADR 0276. The final array remains and static `@no_alloc` checks are unchanged.

On [1,0], f(x) = 1/x fails on the second element before p(y) = 1/(y−1) > 0 can fail on the first. Interleaving changes the SHK-R002 span. Likewise two printing stages would change the order from f₀ f₁ g₀ g₁ to f₀ g₀ f₁ g₁. Tests compare legacy output and failure code/span, check rejection of Console callbacks by the type checker and exercise effectful calls in two explicit loops. An escaping intermediate, including an extra length read, prevents fusion.

## Bounds proof

Replace a constant Index of an Array instruction by the selected SSA operand only if the signed offset converts to usize and the element exists. Leave operand evaluation in place. On final verified Core, recompute a set of certified Index result IDs per function. This avoids stale facts after compaction. The header's first parameter must receive a nonnegative literal or the checked sum of that parameter and one on every incoming edge, with at least one literal. A checked increment cannot wrap. For the canonical loop, i < len ≤ Int.MAX also implies i + 1 ≤ Int.MAX. Require strict comparison with Length of the identical array or slice SSA value. Cover only the unique true successor and a unique binding jump passing that counter unchanged. Count exceptional predecessors too. A different sequence, inclusive end or negative initial offset retains SHK-R007 and its source span.

The VM's IndexProven skips Shiki offset validation for array and slice storage, retaining safe Rust indexing and the checked fallback for other representations. No portable opcode, dump grammar or self-host compiler change is required. BoundsReport counts constant replacements plus final certified sites. A VM-only proof leaves the Core dump unchanged. The manager verifies before optimization and after each enabled pass. Use the same OptConfig for optimization and compile_with_config. SHIKI_OPT_DISABLE accepts iterator-fusion (fusion) and bounds-check-elim (bce), separately or comma-separated.

## Reproduction

```sh
cargo test -p shiki-interpreter --test ir_opt_fusion_bounds
cargo test --release -p shiki-interpreter --test ir_opt_fusion_bounds measure -- --ignored --nocapture --test-threads=1
```

Apple M4 Max, aarch64-apple-darwin, rustc 1.100.0. The fixture passes 0 through 1023 to a function. The pipeline collects an identity map followed by a positive filter and returns 1023. The counted sum returns 523776. Each time is the median of 11 samples of one VM compilation plus 20 executions, excluding lowering and optimization. The CLI allocator counts successful allocation and reallocation requests in a separate single execution. Sites count static resource operations, bytes measure the canonical dump including the input literals, and checks count static eliminated bounds checks. The other three optimization passes stay enabled.

Repeat the release test seven times and take the median of its seven reported medians for each row. Here “on” means enabled, so the test prints the complementary disable list.

| Work | Fusion | BCE | Intermediate arrays | Push sites | Checks removed | Allocations/run | Resource sites | Core bytes | compile_and_exec_ns |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| map → filter | off | off | 1 | 2 | 0 | 6160 | 9 | 57155 | 12860542 |
| map → filter | on | off | 0 | 1 | 0 | 3088 | 7 | 56600 | 7753792 |
| map → filter | off | on | 1 | 2 | 2 | 6160 | 9 | 57155 | 12714792 |
| map → filter | on | on | 0 | 1 | 1 | 3088 | 7 | 56600 | 7570625 |
| sum | off | off | 0 | 0 | 0 | 17 | 1 | 55665 | 1065083 |
| sum | on | off | 0 | 0 | 0 | 17 | 1 | 55665 | 1070625 |
| sum | off | on | 0 | 0 | 1 | 17 | 1 | 55665 | 1079917 |
| sum | on | on | 0 | 0 | 1 | 17 | 1 | 55665 | 1018167 |

## Decision

Enable the narrow fusion rule. With BCE disabled, fusion reduced median compile-and-execute time by 39.7%, removed 555 dump bytes and saved 3072 allocation requests per run. Those requests include VM storage management. They are distinct from the one logical intermediate array. Keep the independently switchable bounds rule for its verified elimination of redundant checks and fixed-array projections. The sum has no fusion candidate, so the two pairs of sum rows are also repeat controls. BCE moved the median by +1.4% in one pair and −4.9% in the other. The ranges overlap and these results do not establish a repeatable sum speedup. Retain safe storage access and defer broader range analysis pending more evidence.

## Native and JIT emission (Issue #607)

Issue [#607](https://github.com/ks250206/shiki-lang/issues/607), Phase 13.1c, 2026-12-21. The Core serialization, Runtime ABI 3, Slot ABI 3 and Computational Provider ABI 1 are unchanged. `compiler/native_clif.shiki` keeps its symbolic plan and does not repeat the analysis.

`native_codegen::generate_internal` recomputes both sets for each function of the final verified program it emits, after AD lowering and every pass, and never reuses IDs from earlier Core. With `bce` disabled both sets are empty. The bridge for the compiler bootstrap and `--save-temps` captures keeps the fixed default policy, as `shiki_emit_v1` verifies those with the default configuration.

Stage 1. `proven_in_bounds` now shares one matcher, `counted_loops`, with the increment proof. For a certified `Index(seq, i)` whose operands are exactly that sequence and counter, the Slots emitter omits the length load, the unsigned comparison, the cold block and its diagnostic site. It keeps the `ptr` base, the stride load, the narrow and wide lanes and the element load. `StrByte`, `View`, `Update`, `Push` and non-scalar element reads keep their checks. The VM's IndexProven is unchanged.

Stage 2. `proven_increments` certifies `CheckedAdd(i, 1)` only when it is a counter argument on a back edge of a counted loop, and the true successor of the guard dominates the block that defines it. Dominance is computed over every edge, unwind handlers included. Every path to that block passes the body after the latest guard for this SSA value of `i`, so `i < len <= Int.MAX` and `i + 1 <= Int.MAX`. The argument does not assume that any addition traps and does not consult the Index proof. Conversely, the Index proof stays sound: an increment either keeps its check or cannot overflow, so the counter never wraps negative. The shape check still covers every incoming edge, so a negative literal or a second back edge passing `i - 1` rejects the loop. An increment in the header before the guard, or in a latch also reached from the false edge, keeps `sadd_overflow` and `SHK-R001`. A proven increment is emitted as `iadd`.

`Generated` counts emitted elisions separately from proof IDs. `jit::Jit::elided_checks` exposes them. `tests/native_bce.rs` in `shiki-interpreter` compares the opcode histogram of the hot CLIF body, excluding comments, value aliases, the preamble and cold blocks, between default and `bce`. Each omitted bounds check removes exactly one length Slot address (`iconst`, `iadd`), one `load`, one `icmp uge`, one `brif` and one cold block. Each increment replaces `sadd_overflow` and `brif` with `iadd`. The arrays and nonzero-base slices of lengths 0, 1 and 4 each remove two bounds checks and two increments. Small Core fixtures cover `Int.MAX`, inclusive bounds, negative starts, a step of two, a header increment, an unguarded latch, a decrementing back edge, an unwind edge into the header and a `StrByte` beside a proven `Index`. The `shiki-cli` test of the same name runs the legacy evaluator, `run --target jit` and a built executable in both modes and compares exit status, stdout and stderr, including `defer` output and the `SHK-R001` and `SHK-R007` spans. WasmGC and Core JS are outside these completion criteria.

```sh
cargo test -p shiki-interpreter --test native_bce -- --test-threads=1
cargo test -p shiki-cli --test native_bce -- --test-threads=1
```

### Measurement

Apple M4 Max, macOS 27.2.1, aarch64-apple-darwin, rustc 1.100.0, shared with other builds at a load average of 4–5. A debug `shiki` built the executables with `--pipeline core`. The generated code does not depend on the CLI profile. `sum(a)` adds the 1,000,000 elements of an array 300 times, and the slice variant sums `a.view(1, a.len())`. Times are the mean and standard deviation of `hyperfine -N --warmup 3 --runs 21`, which ran the four executables in table order. Each executable printed 899999100.

| Input | `SHIKI_OPT_DISABLE` | Bounds removed | Increments removed | Object bytes | `shiki_fn_0` instructions | Wall time (ms) |
|---|---|---:|---:|---:|---:|---:|
| array sum | `bce` | 0 | 0 | 6696 | 161 | 537.4 ± 1.7 |
| array sum | none | 1 | 1 | 6432 | 133 | 538.1 ± 2.4 |
| slice sum | `bce` | 0 | 0 | 7288 | 161 | 563.7 ± 18.6 |
| slice sum | none | 1 | 1 | 7024 | 133 | 549.9 ± 1.9 |

The executed path of one iteration falls from 30 to 23 arm64 instructions: `ldr`, `cmp` and `b.hs` for the bounds check, and `mov`, `adds`, `cset`, `tst` and `b.ne` for the increment, which becomes `add`. The wall times do not differ beyond noise. The loop still calls `shiki_rt_poll` on every back edge and dispatches on the lane stride, and the removed branches were always predicted. The `run --target jit` timings, which include lowering and compilation in the debug CLI, were 1.108 s and 1.129 s for the array and 1.134 s and 1.099 s for the slice, with `bce` disabled and enabled respectively.

### Decision

Enable both elisions with `bounds-check-elim`. They remove verified code and cold metadata without a measurable time change at this size. Range facts for other bounds, `while` loops whose counter is not the first header parameter, `Update`, and amortizing the back-edge poll remain outside this change.


## Pipelines as one loop, and sorts between two buffers (Issue #658)

Issue [#658](https://github.com/ks250206/shiki-lang/issues/658), 2026-12-22. This extends the first section: `compiler/lower.shiki` now lowers a lazy chain of several stages, `for` over it and its terminal operations directly, instead of keeping the linked `WgIter` fallback for them. Source syntax, the checker, Core operations and dump grammar, Runtime ABI 3, Slot ABI 3, Provider ABI 1 and Host Provider ABI 2 are unchanged. The Rust lowerer and the fusion pass above are unchanged.

### Evaluation order

The order is the one this document already requires, f₀ g₀ f₁ g₁. No array is built between stages. One loop holds one element, runs every stage on it and only then advances the source, so the first trap, its code and its span stay those of the element-by-element evaluation: on `[1, 0]`, a second stage that traps on the first element wins over a first stage that would trap on the second. `take`, `any`, `all`, `find`, `position`, `find_map`, `first` and `take_while` leave the loop without reading the next element. The source and all stage arguments are evaluated once, in source order, before the first element.

| Part | Lowered directly |
|---|---|
| Sources | `a..<b` and `a..=b` (Native), `iter` of Array, Set and Deque, `iter`, `entries`, `keys` and `values` of Map, `chars`, `char_indices`, `char_byte_indices` |
| Stages | `map`, `filter`, `filter_map`, `enumerate`, `zip`, `take`, `skip`, `take_while`, `skip_while`, `flat_map` |
| Terminals | `for`, `collect`, `fold`, `count`, `any`, `all`, `find`, `find_map`, `position`, `first`, `for_each` |

A closure literal is lowered in place with the values its captured variables had when the closure was made: an assignment in the body of `for` or in a later argument does not reach it. A named function or a closure held in a variable is called once per element. An `Option` or tuple made by a stage stays in separate SSA values until something needs it whole. Building a tuple also checks the value depth (SHK-R005), so only tuples of types with a bounded depth stay in parts.

`WgIter` remains for everything else, with its persistence: an iterator that is stored, passed, returned or traversed twice, `chain`, a `zip` whose right side may drop elements, a `flat_map` whose closure does not end in a pipeline, and a pipeline or loop body that suspends (`await`, `yield`) inside a coroutine. The left side of a `zip` is read once more before a text on the right is known to end, as in the interpreter. `WgIter` wrongly gave `chars`, `char_indices` and `char_byte_indices` a known length there and skipped that callback, so it no longer does. `sum`, `min` and `max` have no Core prelude form yet. [#657](https://github.com/ks250206/shiki-lang/issues/657) adds them at the two places `terminal` and `consume` mark.

The callback has no frame of its own when it is lowered in place. The code, message and span of a trap are unchanged, but `SHIKI_BACKTRACE=full` no longer lists the `<closure>` frame. Native already differed from the interpreter there by its `<prelude>` frames.

### Constant-time count

A chain keeps an exact window while each position yields exactly one element: the source, `map`, `enumerate`, `take`, `skip` and `zip` of two such chains. `count()` of such a chain is a subtraction, with SHK-R001 if the length exceeds `Int.MAX`, but only if every `map` callback is proven unobservable. The proof lowers the callback once into a discarded block and requires one straight line of instructions whose behavior is Total. Checked arithmetic, division, indexing, calls and allocation all fail it, and the loop then runs the callback for every element. `skip` moves the window under the same condition. A skipped element whose callback may trap is still evaluated.

`Int.MIN..=Int.MAX` has one element more than a window represents. A flag computed before the loop marks it, unless `a` in `a..=b` is a literal above `Int.MIN`. The first `skip` of at least one element makes the range fit: its window then starts one lower and is read one higher, as for every other range that ends at `Int.MAX`. Skips of any size therefore take constant time.

The conformance program `direct-queries-and-counts`, which counts ranges of 5,000,000,000 elements, used to run into the time limit on Native Core.

### Sorts and traversals

`sorted`, `sort_by_key` and `reverse`, the collection of a plain range and the ordered keys and values of a map have a runtime kernel (`crates/shiki-rt/c/sequence.c`), selected at function entry through the existing `shiki_rt_simd` symbol. The prelude body stays the definition: other backends run it, and Native runs it for layouts the kernel declines.

Two fixed buffers of (key, position) hold the whole sort. The elements move once at the end, with their Slots and headers fetched a few elements ahead. For `Int` and `F64` the key is an order-preserving 64-bit word, sorted by a stable radix pass per byte that differs. -0.0 precedes 0.0, and all NaNs share the last key and keep their order. A `String` uses its first eight bytes, and runs with equal keys are then merged with the full comparison. Other element types use a stable merge with the comparison of `value_compare`. Already ordered input needs no pass. The index a map builds on its first ordered traversal uses the same keys.

`sort_by` calls the user's comparator with the same pairs in the same order as the interpreter, which is visible for a comparator that is not an order or that traps. On Native it alternates between two arrays that it owns. WasmGC copies an array on every update, so it keeps the form that appends to a new array on each pass.

### Direct array loops

The gap between `for x in xs` and `for i in 0..<n` came from choosing the array representation again for every element. The loop versions of #612 already removed it. On this base both take the same time at each size, as does indexing with `xs[i]`, so this change leaves those loops alone.

### Tests

`crates/shiki-cli/tests/selfhost_pipelines.rs` builds with the self-hosted compiler and compares exit status, stdout and stderr with the reference interpreter:

- effect order with Console, State and `defer`, every early exit, a stored iterator traversed twice, and a pipeline around `await`
- 220 pipelines made from every source, stage pair and terminal, at lengths 0, 1 and 7
- the first trap and its span, starting with the `[1, 0]` case
- sort stability, NaN and signed zero order, and a comparator that is not an order, up to 300 elements
- one output on JavaScript and WasmGC for a third of the generated pairs, and on JavaScript for the order and sort programs

One test needs no clock to catch a regression: each pipeline and sort runs at 1,000 and 20,000 elements and must make the same number of allocations, except for the doublings of a growing array. Another counts ranges of 4 × 10¹⁸ elements, which only ends if the count is constant-time.

```sh
cargo test --release -p shiki-cli --test selfhost_pipelines -- --test-threads=1
```

### Measurement

Apple M4 Max, macOS 27.2.1, aarch64-apple-darwin, shared with other builds at a load average of 7–12. Each cell is the median of 7 runs in one process, in ms, for 100,000 / 200,000 / 400,000 elements. Native is `--pipeline core --release` with the Stage 2 compiler of 61854182 and of this change, and the interpreter is `shiki run`. All three printed the same results. `xs` holds pseudo-random `Int`s, and the pipelines reduce with `% 7` as the handwritten loops do.

| Work | Native before | Native after | Interpreter |
|---|---:|---:|---:|
| `for i in 0..<n` | 0.178 / 0.387 / 0.732 | 0.183 / 0.375 / 0.710 | 0.482 / 1.18 / 2.05 |
| `for x in xs` | 0.194 / 0.355 / 0.746 | 0.186 / 0.373 / 0.710 | 0.598 / 1.41 / 2.87 |
| `(0..<n).fold(..)` | 34.5 / 63.5 / 134 | 0.185 / 0.452 / 0.710 | 6.83 / 14.6 / 28.2 |
| `(0..<n).count()` | 31.5 / 64.6 / 119 | < 0.001 | 0.001 |
| `(0..<n).take(n).count()` | 63.3 / 124 / 242 | < 0.001 | 0.001 |
| `(0..<n).filter(f).count()` | 46.5 / 91.4 / 185 | 0.270 / 0.497 / 0.912 | 6.84 / 14.4 / 26.8 |
| the same by hand | 0.205 / 0.409 / 0.847 | 0.221 / 0.409 / 0.777 | 0.552 / 1.19 / 2.19 |
| `(0..<n).collect()` | 32.5 / 66.8 / 131 | 0.011 / 0.018 / 0.029 | 1.30 / 2.76 / 5.27 |
| `xs.iter().map(f).collect()` | 78.5 / 145 / 294 | 1.18 / 2.32 / 4.54 | 7.15 / 14.7 / 28.4 |
| the same by hand | 1.04 / 2.17 / 4.37 | 1.15 / 2.34 / 4.28 | 0.737 / 1.74 / 3.21 |
| `for (i, x) in xs.iter().enumerate()` | 72.1 / 137 / 279 | 0.221 / 0.404 / 0.802 | 27.7 / 54.4 / 108 |
| `for (x, y) in xs.iter().zip(xs.iter())` | 104 / 208 / 411 | 0.273 / 0.456 / 0.995 | 28.5 / 58.3 / 118 |
| the same by hand | 0.223 / 0.442 / 0.886 | 0.221 / 0.406 / 0.884 | 0.804 / 1.68 / 3.37 |
| `xs.iter().any(f)`, no match | 36.0 / 69.8 / 137 | 0.212 / 0.356 / 0.773 | 6.35 / 11.7 / 25.2 |
| the same by hand | 0.194 / 0.387 / 0.746 | 0.212 / 0.355 / 0.750 | 0.613 / 1.04 / 2.54 |
| `for (k, v) in m.iter()` | 70.1 / 141 / 285 | 3.27 / 9.66 / 28.7 | 27.7 / 56.9 / 117 |
| `xs.sorted()` | 133 / 283 / 592 | 0.584 / 1.30 / 2.64 | 0.877 / 1.90 / 3.99 |
| `sorted()` of `F64` | 134 / 287 / 576 | 1.17 / 2.53 / 5.12 | 1.78 / 3.99 / 8.04 |
| `sorted()` of `String` | 218 / 462 / 994 | 2.31 / 7.64 / 17.6 | 9.95 / 21.3 / 43.7 |
| `xs.sort_by_key(f)` | 275 / 543 / 1282 | 3.25 / 6.99 / 14.1 | 15.2 / 28.7 / 63.8 |
| `xs.sort_by(f)` | 115 / 232 / 477 | 83.8 / 174 / 367 | 19.0 / 40.4 / 85.5 |
| `xs.reverse()` | 0.770 / 1.45 / 2.71 | 0.017 / 0.030 / 0.061 | 0.025 / 0.046 / 0.095 |

At 100,000 elements the seven runs stay within 12% of the median, apart from the first map traversal, which builds the index (8.4 ms after, 114 ms before), single slow runs of `for i in` over an index (0.28 ms) and `sorted` of `String` (2.9 ms), and `sort_by_key` before (17%).

Reference-counted allocations of the operation alone, read from `SHIKI_NATIVE_COUNTS`. The working buffers of a sort are not reference-counted and are not included.

| Work | Before, n = 1,000 | Before, n = 100,000 | After, both |
|---|---:|---:|---:|
| `fold` | 4,007 | 400,007 | 0 |
| `count` | 4,006 | 400,006 | 1 |
| `take(n).count()` | 8,010 | 800,010 | 2 |
| `filter(f).count()` | 5,347 | 533,347 | 0 |
| `collect` | 4,008 | 400,008 | 1 |
| `map(f).collect()` | 10,011 | 1,000,011 | 2 |
| `enumerate` | 10,007 | 1,000,007 | 0 |
| `zip` | 15,011 | 1,500,011 | 0 |
| `any` | 5,005 | 500,005 | 0 |
| `m.iter()` | 6,007 | 600,007 | 2 |
| `sorted` | 21 | 35 | 1 |
| `sort_by_key` | 1,015 | 100,022 | 4 |
| `sort_by` | 21 | 35 | 2 |
| `reverse` | 2 | 2 | 1 |

`direct-queries-and-counts` runs in 0.02 s, or 0.24 s on its first launch. Before, it was stopped after 20 s.

`sort_by` is the one row still slower than the interpreter. A comparison costs about 45 ns, nearly all of it the indirect call of the comparator and the general loop edge (`shiki_rt_edge`), which this change does not touch. A copy of the merge with the comparator written in place took about 27 ns per comparison, so inlining alone would not close the gap.

### Other backends and size

The default JavaScript and WasmGC builds go through the same lowering, except for ranges, which stay with `WgIter` there. A pipeline in one loop no longer pulls the iterator prelude into the program. The sorts have no kernel on these backends, and the merge that keeps its two current elements is a little larger. Bytes of the output:

| Program | JavaScript before | after | WasmGC before | after |
|---|---:|---:|---:|---:|
| `for (i, x) in xs.iter().enumerate()` | 274,178 | 265,853 | 6,004 | 766 |
| `enumerate` and `sorted` | 279,888 | 272,526 | 9,038 | 4,409 |
| a range `filter` and `count` | 247,069 | 247,069 | 7,124 | 7,124 |
| a stored iterator, twice | 276,339 | 277,263 | 6,659 | 6,659 |
| `sorted` | 270,169 | 272,064 | 3,504 | 4,114 |
| `sort_by` | 270,161 | 272,056 | 3,568 | 4,178 |
| `sort_by_key` | 272,162 | 275,165 | 4,750 | 6,119 |

An explicit `--pipeline` selects the Rust lowerer, which accepts and rejects the same programs as before.

The compiler uses its own pipelines, so it shrinks: from 4,230 to 3,158 Core functions, where the limit is 8,192, and from 40.3 to 37.0 MB. Stage 2 and Stage 3 are byte-identical.
