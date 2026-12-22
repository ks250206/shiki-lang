# 0287 — Reference count operation elision

Proposed for [#479](https://github.com/ks250206/shiki-lang/issues/479), [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 2b, 2026-12-19.

## Decision

Run `rc-elision` in the shared native JIT and development AOT ownership pipeline after Core verification. Set `SHIKI_OPT_DISABLE=rc-elision` or `all` at compilation to disable it. The Core VM, source-level `@no_alloc` rules and self-hosted IR format are unchanged.

[ADR 0105](0105-uniqueness-inference.md) tracks the last use of a binding. At the native boundary the analogous proof concerns a single SSA slot. Moving its one strong reference leaves the heap count unchanged. Another frame, aggregate, variable or slice owner may still point at the same buffer. Update and push require both a consumable source and a runtime count of one for in-place reuse. A shared source takes the copy path and drops the consumed reference after success.

## Transfer and failure invariants

1. Lower explicit edge and return copies as retains with source cleanup. Dominating owners already threaded through unchanged slots need no physical copy. Run `verify_plan`, cancel each eligible retain and matching release on the same exit, then run `verify_plan` again before CLIF generation. A borrowed source lacks a matching release. Repeated sources and protected block inputs stay conservative. Each alternative exit accounts for its own remaining owners, including values used only on a different arm.
2. Poll before taking a back edge. Stage all incoming values in scratch space, retaining projected payloads and copies. Clear moved sources, drop dead slots and old destinations, then install the staged values. This also handles swaps and self-edges. The verifier rejects a repeated source with a move because the emitter maps moves by source ID. Return moves clear the source before frame teardown.
3. Existing step moves can also cancel a physical copy immediately followed by source cleanup. Aggregate construction takes the final occurrence in physical field order after all depth and allocation checks. The slot helper encodes a move mask with bit 7 of the operation code and pads the mask to preserve descriptor alignment. In-place writes transfer the buffer reference directly. On failure before installation, no such move has committed. The internal finish helper receives a move flag. Regenerate objects and the matching runtime together.
4. Reads borrow. Scalar comparisons have no heap operands. Heap projections and views still acquire a reference. `Frame::entry_borrows` lists the parameters that run on the caller's pin without a reference of their own. Each is a `Borrow` parameter, confined to the entry block (a borrow needed as an input to another block is materialized) and `Borrow` on every indirect boundary in `Frame::boundaries`: the trait declaration's modes for a `MakeDyn` slot, the environment pin then Own for an `Op::Closure` target. `verify_plan` checks all three; the entry block also treats each as a borrowed slot, so it is never moved. At runtime each call site passes a per-argument transfer byte (0 retain, 1 move, 2 caller-pinned Borrow). `shiki_rt_frame` aliases without a retain only when the caller passed 2 and the callee lists the parameter. Any other combination retains or takes a reference that the frame releases at exit, so an implementation may mark a parameter `local` that its trait does not. This entry-only rule covers declared `Borrow` parameters. The separate `Frame::read_only` contract (#616, below) covers `Own` parameters that verified Core only reads. Such a slot may stay pinned across blocks and unwind edges, but only for a call that passes a pin. Any other call still transfers ownership. The callee/receiver pin survives even when an Own sibling uses the same slot. The ABI test models `c(c)` with erased operands because Core lacks recursive function types.
5. Unwind liveness propagates through the CFG. Only the inputs of the block's unwind handler stay protected throughout the block. `verify_plan` requires them to remain owned or borrowed at block exit, and a back-edge poll runs before the transfer. Any other input may move at its last use, so copy-on-write reuse continues inside `defer` and `errdefer` scopes. For calls, the callee consumes transferred arguments once its frame exists. Earlier failures leave them in the caller. Failure cleanup scans remaining slots, so an already cleared slot costs no decrement. Handler transfers preserve live inputs and drop other locals. The verifier checks normal and failure obligations by block induction. Bounded replay injects failures on a finite diamond with cleanup. Runtime tests cover loops, cancellation, traps and recursion separately.
6. Calls and masked aggregate constructions (array, record, variant, environment, closure, dyn) clear every moved slot themselves, so no post-step drop helper is emitted for them. Push and update keep it, because their copy fallback leaves a shared consumed source in place.
7. The private slot convention (transfer bytes, entry-borrow flags, move masks, `shiki_rt_finish` arity) is versioned by `native_codegen::SLOT_VERSION`, currently 3 (including the array header stride used by CLIF). The AOT frame table stores it after the ABI version and the C runtime rejects a mismatch with the ABI error.
8. A value whose last use is a borrow normally keeps its slot until the block ends. That extra owner would make a later array write in the same block copy (#580). With `rc-elision` on, the emitter ends it early in two cases, both only when an `Update` or `Push` (or one of the operations below) follows in the block. The last field read of a record goes through the runtime helper, which releases the record after retaining the field, even when the field is a scalar that is otherwise loaded inline. An array of the written type is dropped right after its last read (`Step::last_borrows`). Handler inputs and values used on any exit are never last uses, so failure cleanup and later blocks still find their owners. Stage 2 lowers `r.a.b[i] = v` to match: each record's other fields are read before the written one, so the record dies before the write. A record also dies this way before a call that takes an array read from it, because the callee may write that array. Making an array of a range (`Own`) counts as a write too: the source array dies after the view, and the runtime gets the move flag. If the view then holds the only reference and covers at least half of the capacity, the runtime drops the elements outside it and keeps the buffer. Repeated `Array.pop` is therefore linear. The plan and its verifier are unchanged. An array held by an element of another array (`a[i].xs[j] = v`) still has two owners and is copied.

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

## Phase 14.3b — Direct scalar reads (#616)

A direct call can borrow an ordinary Own parameter for one invocation.
`Frame::read_only` records a contract over the final verified Core. A primitive
array or slice, String or StrView must be used, and every use must be a
length, byte length or scalar index read. The original ID may dominate
multiple blocks. Passing it as an explicit edge argument or returning it
disqualifies the parameter. The same applies to taking a view, projecting a
heap value, storing, capturing, updating or forwarding the parameter.
The analysis excludes effects, lifted and indirect entries, tail-loop
callees and parallel kernels. It never infers a contract from the more
general ABI category `Kind::Read`, which also covers provider operations.

`Step::call_reasons` follows heap argument order. A `PinnedRead` replaces a
single-source Retain, with the caller's slot still live or itself borrowed.
`UnwindPinnedRead` records a pin needed by the handler, even if that is the
only later use. The caller still owns its original cleanup on success and
failure. `DeclaredBorrow` uses the existing local contract. `LastUse` keeps
the move, `Duplicate` preserves the original transfers for every occurrence,
and `RequiresOwner` keeps the copy. Two windows of the same buffer have
different IDs and each retains its backing owner. The runtime still tests
uniqueness before writing. Neither a last use nor an ID comparison proves it.

The existing Slot v3 transfer byte 2 and parameter flag select the borrow
together. Byte 1 still transfers ownership to the same callee at a different
call. A conditional slot's cleanup clears it and decrements only if owned.
A logical Move in the unchanged live-in suffix carries the slot's state
through a branch or loop without touching scratch. The verifier checks this
suffix separately from projected and explicit destinations, reconstructs
later uses including unwind inputs, and checks the action and reason against
the callee contract. Bounded replay tracks the selected state across blocks
and injected failures. See [ADR 0348](0348-liveness-and-ownership.md).

We rejected earlier drops and moving a final duplicate into a borrowed
sibling. They can change CoW, invalidate diagnostic reads or alter the last
release of a reader nested in an aggregate. The pass never shortens the
caller lifetime, changes host cleanup or substitutes a borrow for the
worker's owned window and closure. Runtime ABI 3, Slot 3, Provider 1 and
Host Provider 2 need no changes.

### Linux x86-64 measurements

Compared `2d852f229815` to #616 with Rust 1.97.0, debug CLI, default
optimizations and native Core AOT. Each pair alternated order. Build time
is the median of five warm application builds with the C runtime cached.
Wall time includes startup and `SHIKI_NATIVE_COUNTS=full` over 31 runs after
warmup. Both used nice 19, idle I/O, CPUs 0–3, four Cargo jobs and two
Rayon and Shiki data threads. A scientific workload was running. Small
timing differences are inconclusive.

| Program | Revision | Retain | Release | Alloc = free | Copy bytes | CoW count | Wall ms | Build ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 100,000 reads | 2d852f2 | 100,000 | 100,001 | 1 | 0 | 0 | 5.825 | 56.94 |
| 100,000 reads | #616 | 0 | 1 | 1 | 0 | 0 | 5.085 | 54.10 |
| Two workers | 2d852f2 | 520 | 528 | 8 | 24,576 | 0 | 0.457 | 71.47 |
| Two workers | #616 | 520 | 528 | 8 | 24,576 | 0 | 0.452 | 70.18 |

The [read loop](../crates/shiki-interpreter/tests/rc/pinned.shiki) still
enters 100,001 frames. For the worker control, push 0 through 511 into an
empty Array[Int], compute `ys = xs.par_map(fn(x) { x * 2 })`, then print
`ys[511] + xs[511]` (1533). Both builds reported two workers with no input
allocation or input copy. In [shared_pin](../crates/shiki-interpreter/tests/rc/shared_pin.shiki)
the two slices keep their original elements and the update still makes
one 24-byte copy. In [unwind_pin](../crates/shiki-interpreter/tests/rc/unwind_pin.shiki)
the handler prints the original array after the bounds failure.

Clang 21 ASan and UBSan instrumented the AOT C runtime for both pass
settings on all RC fixtures and the worker control, plus the standalone
counts, parallel and host reader C harnesses. The checks include leak
detection and the reader file descriptor before and after final release.
Generated machine code itself is outside the C instrumentation.
