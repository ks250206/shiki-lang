# 0287 — Reference count operation elision

Proposed for [#479](https://github.com/ks250206/shiki-lang/issues/479), [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 2b, 2026-12-19.

## Decision

Run `rc-elision` in the shared native JIT and development AOT ownership pipeline after Core verification. Set `SHIKI_OPT_DISABLE=rc-elision` or `all` at compilation to disable it. The Core VM, source-level `@no_alloc` rules and self-hosted IR format are unchanged.

[ADR 0105](0105-uniqueness-inference.md) tracks the last use of a binding. At the native boundary the analogous proof concerns a single SSA slot. Moving its one strong reference leaves the heap count unchanged. Another frame, aggregate, variable or slice owner may still point at the same buffer. Update and push require both a consumable source and a runtime count of one for in-place reuse. A shared source takes the copy path and drops the consumed reference after success.

## Transfer and failure invariants

1. Lower explicit edge and return copies as retains with source cleanup. Dominating owners already threaded through unchanged slots need no physical copy. Run `verify_plan`, cancel each eligible retain and matching release on the same exit, then run `verify_plan` again before CLIF generation. A borrowed source lacks a matching release. Repeated sources and protected block inputs stay conservative. Each alternative exit accounts for its own remaining owners, including values used only on a different arm.
2. Poll before taking a back edge. Stage all incoming values in scratch space, retaining projected payloads and copies. Clear moved sources, drop dead slots and old destinations, then install the staged values. This also handles swaps and self-edges. The verifier rejects a repeated source with a move because the emitter maps moves by source ID. Return moves clear the source before frame teardown.
3. Existing step moves can also cancel a physical copy immediately followed by source cleanup. Aggregate construction takes the final occurrence in physical field order after all depth and allocation checks. The slot helper encodes a move mask with bit 7 of the operation code and pads the mask to preserve descriptor alignment. In-place writes transfer the buffer reference directly. On failure before installation, no such move has committed. The internal finish helper receives a move flag. Regenerate objects and the matching runtime together.
4. Reads borrow. Scalar comparisons have no heap operands. Heap projections and views still acquire a reference. `Frame::entry_borrows` lists the parameters that run on the caller's pin without a reference of their own. Each is a `Borrow` parameter, confined to the entry block (a borrow needed as an input to another block is materialized) and `Borrow` on every indirect boundary in `Frame::boundaries`: the trait declaration's modes for a `MakeDyn` slot, the environment pin then Own for an `Op::Closure` target. `verify_plan` checks all three; the entry block also treats each as a borrowed slot, so it is never moved. At runtime each call site passes a per-argument transfer byte (0 retain, 1 move, 2 caller-pinned Borrow). `shiki_rt_frame` aliases without a retain only when the caller passed 2 and the callee lists the parameter. Any other combination retains or takes a reference that the frame releases at exit, so an implementation may mark a parameter `local` that its trait does not. The callee/receiver pin survives even when an Own sibling uses the same slot. The ABI test models `c(c)` with erased operands because Core lacks recursive function types.
5. Unwind liveness propagates through the CFG. Only the inputs of the block's unwind handler stay protected throughout the block. `verify_plan` requires them to remain owned or borrowed at block exit, and a back-edge poll runs before the transfer. Any other input may move at its last use, so copy-on-write reuse continues inside `defer` and `errdefer` scopes. For calls, the callee consumes transferred arguments once its frame exists. Earlier failures leave them in the caller. Failure cleanup scans remaining slots, so an already cleared slot costs no decrement. Handler transfers preserve live inputs and drop other locals. The verifier checks normal and failure obligations by block induction. Bounded replay injects failures on a finite diamond with cleanup. Runtime tests cover loops, cancellation, traps and recursion separately.
6. Calls and masked aggregate constructions (array, record, variant, environment, closure, dyn) clear every moved slot themselves, so no post-step drop helper is emitted for them. Push and update keep it, because their copy fallback leaves a shared consumed source in place.
7. The private slot convention (transfer bytes, entry-borrow flags, move masks, `shiki_rt_finish` arity) is versioned by `native_codegen::SLOT_VERSION`, currently 3 (including the array header stride used by CLIF). The AOT frame table stores it after the ABI version and the C runtime rejects a mismatch with the ABI error.

## Review resolutions

- **Entry borrow across `dyn`.** `trait Mix { fn mix(self: Self, a: Array[Int], b: Array[Int]) -> Int }` with `impl Mix for M { fn mix(self: Self, local a: ...) }` and `m.mix(x, x)` previously aliased `a` while `b` carried the only reference. An in-place push in the body then freed the buffer `a` still pointed to (ASan heap-use-after-free, `101` instead of `102`). The trait boundary is Own, so `M::mix` has no entry borrows, and the caller's transfer byte would block the alias even without that. Regression: `rc/dyn_local` on JIT and AOT.
- **Q1, Switch payload and selector.** An edge may move the selector while projecting its payload. `shiki_rt_edge` stages every source, retaining the projected fields, before it clears any moved slot. Regression: `rc/switch_move`.
- **Q2, unwind scope.** See invariant 5. Regressions: `rc/defer_loop` (100 pushes in a `defer` scope, 3 allocations and no retains) and `rc/defer_trap` (moves in earlier steps and a loop, then a bounds trap unwinding through `errdefer` and `defer`).
- **Q3, trap in an entry-borrowing callee.** The trapped frame's teardown skips the borrowed slot, and the caller's handler still owns and releases the argument. Regression: `rc/borrow_trap`.

## Measurements

Darwin arm64, Rust 1.100.0, debug build. The comparison toggles only this pass on the same revision. Static counts sum explicit plan actions including alternative failure lists. Dynamic counts measure strong increments and decrements including child destruction, excluding null slots, borrowed drops and initialization to one. The counters therefore satisfy `alloc + retain = release` at complete teardown. Header counts exclude frame allocation and buffer reallocations.

| 100 pushes | Disabled | Enabled |
|---|---:|---:|
| Static retain / release | 4 / 11 | 0 / 7 |
| JIT and AOT dynamic retain / release | 302 / 303 | 0 / 1 |
| Allocated / freed headers | 1 / 1 | 1 / 1 |
| JIT function bytes | 1,760 | 1,760 |
| Linked AOT bytes | 53,240 | 53,240 |
| JIT median ns per call | 26,719 | 25,880 |
| AOT median ns per process | 5,869,500 | 5,699,792 |

JIT takes the median of 11 batches of 100 counted calls after compilation. AOT includes process startup over 31 alternating runs after warmup. Timing varies with host load and does not establish a speedup. The baseline already reuses the unique array. No allocation reduction is expected for this loop.

| Fixture | Disabled retain / release | Enabled retain / release | Allocated = freed, both modes |
|---|---:|---:|---:|
| Branch and three-way match | 17 / 30 | 0 / 13 | 13 |
| Caller alias and slice | 4 / 8 | 2 / 6 | 4 |
| Bounds failure | 4 / 9 | 0 / 5 | 5 |
| Bounds failure with cleanup | 5 / 10 | 1 / 6 | 5 |

Both backends produced the same counts. Tests compare stdout, exit status and diagnostics with the legacy interpreter after removing the two counter lines.

## Reproduction

```sh
cargo test -p shiki-interpreter --test native_rc_elision --test native_abi -- --nocapture
cargo test -p shiki-cli --test native_object rc_elision -- --nocapture
cargo build -p shiki-cli
src=crates/shiki-interpreter/tests/rc/loop.shiki
for mode in rc-elision none; do
  SHIKI_OPT_DISABLE=$mode SHIKI_NATIVE_COUNTS=1 target/debug/shiki run "$src" --target jit --pipeline core
  SHIKI_OPT_DISABLE=$mode target/debug/shiki build "$src" --target native --pipeline core -o "/tmp/479-$mode"
  SHIKI_NATIVE_COUNTS=1 "/tmp/479-$mode"
  wc -c "/tmp/479-$mode"
done
```

```python
from statistics import median
from subprocess import run
from time import perf_counter_ns
samples = {m: [] for m in ("rc-elision", "none")}
for i in range(32):
    for mode in (list(samples) if i % 2 else reversed(samples)):
        start = perf_counter_ns()
        run(["/tmp/479-" + mode], check=True)
        if i:
            samples[mode].append(perf_counter_ns() - start)
for mode, times in samples.items():
    print(mode, median(times))
```

### Runtime sanitizer check on macOS

Instrument the C helpers used by the JIT and the C runtime linked into AOT. This covers the slot and heap accesses in C. Cranelift machine code itself is outside Clang instrumentation. Both modes on the ten RC fixtures plus swaps, list, dynamic dispatch, recursion, trapped update, lambda and copy-on-write ran without ASan or UBSan diagnostics, with identical JIT and AOT stdout. Each run reported equal allocation and free counts. The bounds, cleanup, `defer_trap`, `borrow_trap` and recursion cases intentionally exit with a Shiki diagnostic.

```bash
tmp=$(mktemp -d)
lib=$(clang --print-resource-dir)/lib/darwin
flags="-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer"
CFLAGS="$flags" CARGO_TARGET_DIR="$tmp/jit" cargo rustc -p shiki-cli --bin shiki -- \
  -C link-arg="$lib/libclang_rt.asan_osx_dynamic.dylib" -C link-arg="-Wl,-rpath,$lib"
printf '#!/bin/sh\nexec clang %s "$@"\n' "$flags" > "$tmp/cc"
chmod +x "$tmp/cc"
for src in crates/shiki-interpreter/tests/{rc/*,native_cases/{swaps,list,dyn,recursion,trapped_update,lambda,cow}.shiki}; do
  for mode in rc-elision none; do
    SHIKI_OPT_DISABLE=$mode SHIKI_NATIVE_COUNTS=1 "$tmp/jit/debug/shiki" run "$src" --target jit --pipeline core
    SHIKI_OPT_DISABLE=$mode CC="$tmp/cc" target/debug/shiki build "$src" --target native --pipeline core -o "$tmp/app" &&
      SHIKI_NATIVE_COUNTS=1 "$tmp/app"
  done
done
```
