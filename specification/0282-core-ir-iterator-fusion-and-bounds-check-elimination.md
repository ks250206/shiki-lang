# 0282 — Core IR iterator fusion and bounds-check elimination

- Proposed for [#480](https://github.com/ks250206/shiki-lang/issues/480), [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 2b, 2026-12-19
- Builds on [sequences](0268-core-ir-sequences-and-views.md) and the [verified pass manager](0276-core-ir-pass-manager-const-fold-and-dce.md).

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
