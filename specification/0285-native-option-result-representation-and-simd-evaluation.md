# 0285 — Native `Option` / `Result` Representation Optimization and Cranelift `I64X2` SIMD Candidate Evaluation

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#481](https://github.com/ks250206/shiki-lang/issues/481), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 2b)
- **Related:** [#452](https://github.com/ks250206/shiki-lang/issues/452)
- **Builds on:** [ADR 0272](0272-native-abi-and-ownership-conventions.md), [ADR 0273](0273-shared-cranelift-clif-generator.md), [ADR 0274](0274-cranelift-jit-for-run-and-test.md), [ADR 0275](0275-cranelift-object-emission-and-dev-linking.md), [ADR 0276](0276-core-ir-pass-manager-const-fold-and-dce.md), [ADR 0277](0277-native-composites-cleanup-and-switchover.md)

## Context

ADR 0277 (#475) introduced the shared C99 slot runtime (`values.c`) and Cranelift composite translator (`emit/slots.rs`) for `shiki run/test --target jit` and `shiki build --target native --pipeline core`. In that baseline:

1. **Boxed `Option` and `Result` wrappers.** Only fieldless enums (`Repr::EnumTag`) avoided heap allocation. Built-in `Option[T]` and `Result[T, E]` lowered to `Repr::BoxedAdt` (`PassMode::Own`), so every `None`, `Some(x)`, `Ok(x)`, `Err(e)`, and `?` re-wrap allocated a reference-counted `Header` plus a `Slot` payload buffer via `calloc` and released both via `free` and `shiki_rt_edge` cleanup records.
2. **Scalar per-instruction slot helper loops.** Loops over `Array[Int]` and `Slice[Int]` executed each `Length`, `Compare`, `Branch`, `Index`, and `CheckedAdd` through C slot helpers (`shiki_rt_value`, `shiki_rt_word`, `shiki_rt_edge`). Meanwhile, [#452](https://github.com/ks250206/shiki-lang/issues/452) proposes portable SIMD vectors (`Simd[T, N]`), and Epic #455 Phase 2b (#481) requires measuring `Option` / `Result` tag/box elision **separately** from Cranelift 128-bit SIMD (`types::I64X2`) loop vectorization across empty sequences, odd/remainder lengths, and signed 64-bit integer overflow (`SHK-R001`), enabling by default **only** transformations that demonstrate a net empirical benefit without diagnostic or cleanup regressions.

## Decision

1. **Independent Native optimization configuration and environment toggles (`native_abi/mod.rs`, `native_codegen/{mod.rs,jit.rs}`).**
   - `NativeOptPass` enumerates `OptionRepr` (`option-repr`) and `Simd` (`simd`), configured via `NativeOptConfig { option_repr: bool, simd: bool }`.
   - `SHIKI_NATIVE_OPT_ENABLE` enables named passes (or `all` / `*`; `none` is a no-op) on top of `NativeOptConfig::default()`, and `SHIKI_NATIVE_OPT_DISABLE` disables named passes (`option-repr`, `simd`, `all` / `*`, `none`) with disable taking precedence when both are set. Unrecognized tokens are rejected deterministically before execution as `SHK-B001` (`invalid SHIKI_NATIVE_OPT_DISABLE`).
   - `generate_with_config`, `jit::compile_with_config`, `jit::compile_verified_with_config`, and `object_with_config` allow deterministic in-process testing across all `2^2 = 4` pass combinations without mutating process-global environment variables.
   - Issue #611 later added the emission-only passes `slot-sync` and `value-ops` ([ADR 0333](0333-native-slots-hybrid-ssa.md)), both enabled by default and accepted by the same variables.

2. **Native `Option` and `Result` unboxed and null-pointer niche representations (`option-repr` — ENABLED by default).**
   - When `option_repr` is enabled, `Repr::of_with` assigns specialized representations to built-in `Option[T]` and `Result[T, E]` while preserving `sizeof(Slot) == 40` bytes on 64-bit targets (reusing the existing 4-byte padding after `Slot::kind` for `U inner` and a C99 `union { size_t len; int64_t payload; } u` for full 64-bit immediate payloads even on 32-bit targets):
     - **`Repr::InlineOption(Option<Scalar>)` (`PassMode::Immediate`)** for `Option[Unit]`, `Option[Bool]`, and `Option[Int]`: `None` uses `TAG` (`owner == NULL`, `word = 0`, `ptr = "None"`) and `Some(x)` uses `INLINE` (`owner == NULL`, `word = 1`, `inner = x.kind`, `u.payload = x.word`, `ptr = "Some"`). Zero heap allocations and zero `shiki_rt_edge` drop sites are emitted.
     - **`Repr::InlineResult(Option<Scalar>)` (`PassMode::Immediate`)** for `Result[T, E]` where both `T` and `E` are in `{Unit, Bool, Int}`: both `Ok(x)` (`word = 0`) and `Err(e)` (`word = 1`) use `INLINE` with `owner == NULL`, eliminating 100% of heap allocations and drop transfers across construction, `match`, and `?` propagation.
     - **`Repr::NicheOption` (`PassMode::Own`, ABI layout `[Scalar::Ptr]`)** for single-level `Option[T]` where `T` is guaranteed to own a non-null `Header*` (`String`, `Array[U]`, or non-`Option`/non-`Result` `BoxedAdt` records, tuples, and payload-carrying user enums): the slot kind is `NICHE_OPT` for both variants and **no discriminant is stored anywhere**: `None` is exactly `owner == NULL` (an all-zero slot), and `Some(x)` moves/retains `x`'s slot unchanged (`owner = x.owner`, which `verify_repr_plan` certifies is non-null, plus `x`'s own `word`, `ptr`, and `u.len` payload fields; only `inner = x.kind` records the payload's kind) with **zero outer `Option` heap allocation**. Construction uses dedicated slot op `33`, which never writes `Slot.word`. Every discriminant read is derived from the owner alone: `Switch` calls `shiki_rt_word(frame, id, u32::MAX - 1)`, which returns `owner != NULL`, and `select`s variant `1` (`Some`) or `0` (`None`); `IsVariant` uses slot op `34` (`(owner != NULL) == imm`); `show()` prints `None` or `Some(` from `owner == NULL` / `owner != NULL`. `project()` returns `x`'s original slot (only `kind` restored from `inner`), `depth()` is `owner->depth + 1` for `Some` and `1` for `None` so `VALUE_DEPTH_LIMIT` matches boxed execution exactly (a 50,000-node `struct Node { next: Option[Node] }` chain is depth 100,000 and succeeds; one more `Some` is depth 100,001 and traps `SHK-R005` at the same span in all modes), iterative `show()` formatting (`Some("...")`, `[Some(...), None]`) matches boxed execution, and reference counts preserve `Array` copy-on-write uniqueness (`strong == 1`).
     - **`Repr::UnboxedResult` (`PassMode::Own`)** for `Result[T, E]` mixing immediate scalars (`Unit`, `Bool`, `Int`) and non-null heap payloads (`String`, `Array`, non-`Option`/`Result` `BoxedAdt`), such as `Result[Int, String]`: scalar variants (`Ok(42)`) use `INLINE` (`owner == NULL`, 0 allocations) and heap variants (`Err("msg")`) use `NICHE_OK` / `NICHE_ERR` reusing the payload's `Header*` (0 outer `Result` allocations).
     - **Nested safety boundary:** Nested `Option[Option[T]]`, `Option[Result[T, E]]`, `Result[Option[T], E]`, views (`Slice`, `StrView`), closures, and `dyn Trait` keep `Repr::BoxedAdt` so `None`, `Some(None)`, and `Some(Some(x))` remain strictly distinguishable.
   - **Verifier:** `native_abi::verify_repr_plan` runs alongside `verify_plan` on every compilation, certifying that no unboxed/niche representation appears when `option-repr` is disabled and that every `NicheOption`, `InlineOption`, `InlineResult`, and `UnboxedResult` satisfies its payload non-nullability and `PassMode` invariants when enabled.

3. **Cranelift 128-bit `I64X2` SIMD reduction candidate (`simd` — DISABLED by default, preserved as verified opt-in).**
   - `native_codegen/emit/simd.rs` recognizes and verifies loop-invariant `Array[Int]` and `Slice[Int]` checked-addition reduction loops across `while i < xs.len()` and `for i in start..<xs.len()` shapes (including `defer` / `errdefer` `protect`-split block chains).
   - **Rejected shapes:** loops that perform effects (`Perform`, e.g. `println`) or calls, index a different array than the bound's sequence, step by anything but `i + 1` (e.g. `i + 2`), or whose condition and body blocks disagree on the `unwind` handler are not candidates (`simd_loops() == 0`), and fall back to scalar execution.
  - **Pre- and post-lowering verifiers:** `simd::analyze_and_verify` certifies single-backedge loop structure, loop-invariant sequence ownership, absence of internal `PassMode::Own` allocations or drops, `unwind` handler compatibility, and non-escaping internal SSA values before CLIF emission. Post-translation, `cranelift_codegen::verify_function` verifies all generated CLIF, and `generate_internal` enforces that `i64x2` instructions appear if and only if `simd` lowered at least one loop.
   - **Exact sequential `SHK-R001` overflow semantics in `I64X2`:** Because signed 64-bit overflow is non-associative across intermediate sums (`[Int.MAX, 1, -1, 0]` must trap at index `1`, whereas `[Int.MAX, -Int.MAX, Int.MAX, -Int.MAX]` must succeed with `0`) and Cranelift `0.138.2` does not support `sadd_overflow` on vector types, each 2-lane `I64X2` iteration guards `i >= 0 && i < len - 1`, loads two `Slot.word` elements at byte stride `sizeof(Slot)`, computes sequential prefix sums `[s0, s1]` via `iadd.i64x2`, checks two's-complement signed overflow across both lanes simultaneously via `bxor` + `band` + `vhigh_bits`, polls deadlines every 512 pairs (`(i & 1022) == 0`), and delegates any overflowing pair `(fail_i, fail_acc)` or odd trailing remainder element to the scalar header so `SHK-R001` UTF-8 spans, backtraces, and `defer` / `errdefer` state match scalar execution byte-for-byte. Lane 0 is checked independently, so a pair whose second lane would wrap back into range (`init = Int.MAX`, `xs = [1, -2]`) still traps at `i = 0` with `acc = Int.MAX`; the differential tests compare stdout written before the trap (including `defer` output), code, span, and backtrace against the interpreter with SIMD off and on, on both JIT and AOT.
   - **Empirical adoption decision (`simd: false` by default):** Isolating `I64X2` vectorization against an equivalent direct-CLIF scalar `sadd_overflow` loop (holding C-helper hoisting constant) shows that on ADR 0277's 40-byte `Slot` stride, `I64X2` is **11%–45% slower** than scalar CLIF on odd/small lengths (`N = 1, 3, 17, 1025`), **ties (`0%`)** on even lengths (`N = 64`), and increases `.text` machine code size by **+464 B (+19.0% vs. baseline; +100 B vs. scalar CLIF)** due to strided scalar loads, GPR-to-SIMD lane packing (`scalar_to_vector` + `insertlane`), and 8-instruction software overflow bitmasking vs. hardware scalar `adds` + `b.vs`. Per `#481`'s rule (`利益のある変換だけ有効にする`), `option-repr` is enabled by default while `simd` remains disabled by default (opt-in via `SHIKI_NATIVE_OPT_ENABLE=simd`) until packed contiguous `[i64]` storage or explicit `#452` `Simd[T, N]` types eliminate strided gather and sequential overflow serialization.

## Measurements and Reproducibility

Measured on macOS `aarch64` (Apple Silicon), 2 warmup runs + 21 timed runs per configuration via:

```sh
cargo test -p shiki-interpreter --test native_opt_repr_simd -- --ignored --nocapture
```

### Table 1 — `Option` / `Result` Representation (`option-repr`, `simd = false`)

| Workload (10,000 iterations) | `option-repr` OFF (boxed) Median / P95 (µs) | `option-repr` ON Median / P95 (µs) | Time Delta | `alloc_count = free_count` (`OFF -> ON`) | `.text` (`OFF -> ON`) | `.o` (`OFF -> ON`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `Option[Int]` construction + `match` | 6,321.2 / 6,539.9 | 5,694.2 / 5,909.2 | **-9.9%** | **10,000 -> 0 (-100%)** | 2,068 -> 2,044 B (-24 B) | 8,984 -> 8,840 B (-144 B) |
| `Result[Int, Int]` `?` propagation + `match` | 9,242.4 / 9,882.1 | 8,450.2 / 8,883.0 | **-8.6%** | **20,000 -> 0 (-100%)** | 2,740 -> 2,740 B (0 B) | 11,128 -> 11,080 B (-48 B) |
| `Option[String]` null-pointer niche lookup (`owner != NULL` discriminant) | 7,030.1 / 7,395.3 | 6,767.4 / 7,126.5 | **-3.7%** | **10,005 -> 5 (-99.95%)** | 2,296 -> 2,312 B (+16 B) | 10,440 -> 10,448 B (+8 B) |
| `Result[Int, String]` mixed `Ok`/`Err` | 6,996.4 / 7,286.7 | 6,311.8 / 6,420.0 | **-9.8%** | **10,001 -> 1 (-99.99%)** | 2,160 -> 2,160 B (0 B) | 9,576 -> 9,576 B (0 B) |

Table 1 was re-measured after `Repr::NicheOption` switched to genuine null-pointer tag elision (no stored discriminant; `match` derives `Some`/`None` from `owner != NULL`). The `Option[String]` row's `+16 B` `.text` is the `select` that turns the owner test into a variant index at each `match`.

### Table 2 — Cranelift `I64X2` SIMD Reduction Candidate vs. Slot Baseline and Scalar CLIF

| Sequence Length × Repetitions | `none` (slot-helper) (µs) | `option-repr` only (µs) | Direct-CLIF Scalar `sadd_overflow` (µs) | `simd` only (`I64X2`) (µs) | `both` (`option-repr` + `simd`) (µs) | `I64X2` vs. Scalar CLIF |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `N = 0` (empty) × 2,000 | 1,165.5 | 1,099.8 | 1,149.7 | 1,113.2 | 1,032.4 | ~tie |
| `N = 1` (singleton) × 2,000 | 1,492.3 | 1,468.0 | **1,094.9** | 1,576.4 | 1,576.3 | **+44.0% slower** |
| `N = 3` (odd small) × 2,000 | 2,254.6 | 2,304.6 | **1,121.3** | 1,521.3 | 1,553.2 | **+35.7% slower** |
| `N = 17` (odd medium) × 1,000 | 4,069.8 | 4,180.3 | **602.4** | 873.4 | 792.1 | **+45.0% slower** |
| `N = 64` (even medium) × 500 | 6,919.5 | 7,221.9 | **380.8** | 382.6 | 375.8 | **+0.5% (tie)** |
| `N = 1025` (odd large) × 100 | 23,155.9 | 26,694.8 | **565.3** | 628.8 | 628.6 | **+11.2% slower** |
| **Generated Size** (`CLIF` / `.text` / `.o`) | 16,045 / 2,444 / 11,256 B | 16,045 / 2,444 / 11,256 B | 18,213 / 2,808 / 11,816 B | 18,976 / 2,908 / 11,912 B | 18,976 / 2,908 / 11,912 B | **+763 B CLIF / +100 B `.text`** |

### Summary of Adoption Decisions

| Transformation | Flag Name | Default | Rationale |
| --- | --- | --- | --- |
| Unboxed scalar & null-pointer niche `Option` / `Result` | `option-repr` | **Enabled** | Eliminates 100% of `Option`/`Result` wrapper heap allocations, reduces execution time by 4%–10%, and changes `.text`/`.o` size by at most +16 B (niche `select`) with zero diagnostic regressions. |
| Cranelift 128-bit `I64X2` checked sequence sum vectorization | `simd` | **Disabled** (opt-in via `SHIKI_NATIVE_OPT_ENABLE=simd`) | Although faster than unlowered C slot helpers for `N >= 3`, isolating `I64X2` against scalar CLIF (`sadd_overflow`) shows 11%–45% regressions on odd/small inputs, 0% gain on even inputs, and +464 B `.text` growth due to 40-byte `Slot` gather and software `I64X2` sequential signed-overflow checking. |

## Verification

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --all-targets
cargo check -p shiki-interpreter --target wasm32-unknown-unknown
cargo test -p shiki-interpreter --test native_abi --test native_clif --test native_jit --test native_composites --test native_opt_repr_simd --test ir_opt --test guide
cargo test -p shiki-cli --test jit --test native_object --test selfhost_ir
```
