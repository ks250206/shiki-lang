# 0282 — Core IR iterator fusion and bounds-check elimination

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

