# 0281 — Core IR inlining and tail recursion

Proposed, 2026-12-19. Tracks [#477](https://github.com/ks250206/shiki-lang/issues/477)
in [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 2b.
Extends [ADR 0276](0276-core-ir-pass-manager-const-fold-and-dce.md).

## Amendment for [#856](https://github.com/ks250206/shiki-lang/issues/856)

Stage 2 may replace a finite self-tail recurrence with an ordinary Core loop
before the logical tail-jump pass. This supersedes the depth and backtrace
rules below for these loops. A pure function can qualify when it advances an
integer by one toward an invariant bound and has no intervening calls, effects
or cleanup. The comparison and checked arithmetic keep their source locations.
For example, an ascending sum can take 15,000 steps in O(1) stack space.
The backtrace shows one activation and the iterations consume no logical calls.

The tree-walking interpreter still counts every call toward 10,000. Non-tail
recursion still traps with `SHK-R005` at the applicable depth or stack limit
on all targets. Self calls left as logical tail jumps also retain their depth
checks. Set `SHIKI_OPT_DISABLE=tail-rec` to disable loop conversion.

## Amendment for [#1266](https://github.com/ks250206/shiki-lang/issues/1266)

In native AOT objects, a self call may become a loop although other direct
calls stay in the function, and although its result still goes into an
associative operation. `sum(left) + sum(right)` keeps the call of `sum(left)`
and continues with `right` in the same frame. This replaces the earlier rules
that the loop contains no other call and that any trailing work disqualifies
the site. The limit on the call depth, `SHK-R005` and the backtraces do not
change. See [Accumulators and other calls](#accumulators-and-other-calls-1266).

## Decision

Run `inline`, `tail-rec`, `const-fold`, `unreachable-blocks`, then
`dead-value-elim`. Verify the input and each enabled pass's output. Use
`SHIKI_OPT_DISABLE=inline` or `SHIKI_OPT_DISABLE=tail-rec` independently,
or `SHIKI_OPT_DISABLE=inline,tail-rec` for the previous pipeline. `tco`
is an alias for `tail-rec`. Both passes retain all function IDs and signatures.

For native multi-block expansion and logical depth checks, see
[ADR 0422](0422-core-inliner-and-batched-depth-checks.md).

### Leaf expansion

Only expand reachable direct calls from an unreferenced root. Mark direct
targets, closure code, environment owners and dynamic method implementations
as referenced.
This prevents removing even the last call at the depth boundary inside a
recursive caller. Skip lifted functions and callers or callees with local
parameters. Require a pure call and a pure single-block callee ending in
return, with no unwind edge and at most 16 instructions. Every instruction
must be Total or MayTrap(Resource) under ADR 0258. Exclude environment
construction because the VM can diagnose exhaustion of its environment
arena. No eligible body has an outgoing call, so it cannot belong to a
recursive cycle. Checked arithmetic, indexing, contracts and cleanup code
keep their original frames.

Clone instructions at the call site with fresh IDs and original spans.
Map parameters to already evaluated arguments, then redirect result uses
through the returned value, including identity chains across blocks.
Compact SSA IDs before verification. Subsequent passes can fold predicates
and discard dead constructors. Retaining the original function can increase
the number of allocation sites when a live constructor is copied.

### Single-site countdown

Select a pure, non-lifted function with no local parameter, unwind, trap,
resume, existing tail edge, perform or other call. Require at least one
external direct call and require every such call to supply a first argument
defined by a literal in 0..=499 in its block. Match an entry test
`n <= 0` on the first parameter and a final direct self-call in its false
successor passing `n - 1`. The result must have exactly one use, either a
return or a jump to an empty one-parameter return join. The latter is how
Core lowers an if expression. Do not move any checked operation or remove
its span. Trailing work and postconditions disqualify the site.

Shift every old block by one and remap all targets. A fresh b0 forwards
entry arguments to b1 because the verifier forbids incoming edges to b0.
The recursive site becomes a `tail_jump` to b1 at the original call span.
Parallel edge copies rebind the parameters. The verifier checks this edge
like a jump and rejects multiple logical sites, nested calls, `perform`
operations and unwind handlers in a tail loop. Only the native AOT pass may
[allow direct calls](#accumulators-and-other-calls-1266). The dump, borrow analysis,
SCCP, DCE and VM liveness all follow the edge.

The literal threshold is a selection heuristic. It cannot prove remaining
stack space or bound host calls through `Executable::call`. The VM checks
physical depth plus the logical iteration count at each tail edge, using
the same call polling and target-specific depth limit as direct calls.
A successful edge increments a counter without saving another register
file. On failure the VM reconstructs repeated frames from that count and
the single call span, including the attempted callee on SHK-R005. Returning
or unwinding to a physical caller resets the count. This also preserves
backtraces for overflow in the accumulator. A 600-step call is excluded
but is below the native limit of 10,000. The depth regression uses 20,000.

### Downstream backend contract

Non-VM Core backends (`core_rust`, `core_js`, `native_codegen`, `wasmgc`)
must preserve the logical call semantics of `Exit::TailJump` in one of two
ways:

1. Lower `Exit::TailJump(edge)` as a parallel-copy loop jump to
   `edge.target` paired with a logical call-depth check/increment against
   the target's call-depth limit and single-site frame tracking at the
   terminator span (reconstructing the repeated logical frames on `SHK-R005`
   or any semantic trap, and resetting the logical count on return or unwind
   to the caller).
2. Run the Core optimizer with `OptConfig::default().disable(OptPass::TailRec)`
   when lowering a pre-TCO Core CFG that has not yet implemented
   `Exit::TailJump` lowering.

`wasmgc` implements contract 1 (#641). A `wasm-gc` tail edge passes its
call site to the host like a real call, so a trap in iteration *k* reports
*k* repeated frames, and a return resets the depth to its value at entry.
The direct WASI output prints no backtrace. It only counts the iterations.
ADR 0269 describes the stack budget, and the one known difference in the
depth of calls through `dyn`.

### Native AOT self tail loops (#587)

`native_codegen` implements contract 1. The selection widens only for
user AOT objects. `ir::opt::verify_aot` first runs `verify_native`, so a
shallow countdown whose body cannot trap still becomes an ordinary `jump`
as before. It then rewrites each remaining self tail call. The VM, the
JIT, `core_js` and the compiler's own bootstrap build keep `verify_native`.
`SHIKI_OPT_DISABLE=tail-rec` keeps every call.

The pass takes the last self call whose result reaches a `return` unchanged
or through an [accumulator](#accumulators-and-other-calls-1266). On its only
path there, the result may pass joins and the blocks of inlined calls. The
function must have no `perform`, `handle`, unwind edge, existing tail edge,
`local` parameter, declaration, lifted or direct-lambda body. A program with
AD adapters is skipped. These are the verifier's `InvalidTailLoop` rules plus
`handle`, checked before the rewrite. Preconditions stay in the loop body and
run on every logical entry. A postcondition, or any other work on the result,
disqualifies the site. In front of the call, traps, checked arithmetic,
indexing and intrinsics remain allowed. Instructions behind it must be total,
because they now run before the edge. Mutual recursion, calls through closures
or trait objects, and tail calls in effectful functions keep real calls.

The tail edge first stores a call-site row at the original call span in
`ctx.frame`. It then calls `shiki_rt_enter` for the function, as the callee
of a direct call would. That one call polls cancellation and timeouts,
applies the same depth limit (`CALL_DEPTH_LIMIT` = 10,000) and pushes the
caller row for backtraces. Only after it succeeds does the verified
block-level edge plan of ADR 0348 copy the arguments. A swap moves both
values. A duplicate argument retains once per destination. A dead owner is
released once. Failure or cancellation therefore never observes a partial
copy, and the failure path releases the unchanged frame. At the common
exit, after a return or a trap, the function calls `shiki_rt_leave` until
`ctx.depth` equals its value after the first entry, then leaves normally.
The JIT runtime pops its caller list on each leave. A runtime that publishes
its depth limit has no such list, so there the exit stores the depth and the
frame at once (#1266). A trap in iteration *k* reports the same code, span,
message and backtrace with *k* repeated frames as real recursion. The
physical frame and slot allocation are shared by all iterations.

Runtime ABI 3, Slot ABI 3 and the Provider ABI are unchanged. The layout
only names the existing `depth` offset (0) next to `frame`. Direct internal
calls (#610) must keep this order: call-site row, `enter`, then the
parallel copy. They must also restore the depth of every logical frame. A
tail loop may call other functions (#1266), so it is not always a leaf. The
Stage 2 `--emit clif` plan prints `; tail enter` before
the edge. Stage 2 Core itself never contains `tail_jump`, because the
bridge applies the rewrite.

#### Accumulators and other calls (#1266)

`f(a) = x op f(b)` may fold `x` into an accumulator and continue with `b` if
`op` is associative and commutative for every input and cannot trap. The loop
gets the accumulator as one more parameter, which starts at the identity.
The edge passes `acc op x`, and every `return v` becomes `return acc op v`.
`ir/opt/accumulate.rs` accepts these operations on `Int`:

| Operation | Identity |
| --- | --- |
| wrapping `+`, `\|`, `^` | 0 |
| wrapping `*` | 1 |
| `&` | -1 |
| `(x + f(b)) & M` with checked `+` and `M = 2^k - 1` | 0 |

The last one needs a proof that `x` and every result of `f` are in `0..=M`,
with `2 * M` in the range of `Int`. Then no order of the sum can overflow.
Any other checked operation keeps its call, since another order could trap
at another place or not at all. So do all operations on floats, which round.

Other calls may stay beside the edge if each is direct and its type has no
effects, so that no handler can observe the repeated frames from inside. They
are real calls at the depth of the current iteration. Functions of the
prelude keep their shape and do not take part. The pass marks such a function
with `Function::tail_calls`, and only then does the verifier accept the calls.
The flag is not part of serialized Core: a bridge can neither send nor set it.
Without it, the verifier rejects any call in a tail loop, as before.

Each edge still stores its call site, polls and enters a logical frame as
described above. An iteration is exactly as deep as the call that it replaces.
So `SHK-R005` stops the same recursion at the same call, with the same
backtrace, whether the limit is hit at the edge or in a call beside it. The
loop saves machine stack and the work of a call, but no logical depth. Inlined
calls with virtual frames ask for their room again behind each edge.

## Reproduction

```sh
cargo test -p shiki-interpreter --test ir_opt_inline_tco -- --nocapture
cargo test -p shiki-interpreter --test ir_opt --test ir_cleanup --test ir_phase1c --test ir_vm --test guide
cargo test -p shiki-cli --test selfhost_ir
cargo test -p shiki-cli --test pipeline_fallback
# #587: JIT differential, then Stage 2 AOT against the interpreter
cargo test -p shiki-interpreter --test native_tail_jump -- --test-threads=1
cargo test -p shiki-cli --test selfhost_tail_jump -- --test-threads=1
```

For #587, the tests also compare each loop with Stage 0 native output and
with `SHIKI_OPT_DISABLE=tail-rec`. Both keep real calls. The comparison
covers stdout, stderr (JSON with full backtraces) and the exit status.
Each case checks that `alloc_count` equals `free_count`. The cases cover a
two-value swap, duplicate arguments, shared `String`, `Array`, struct and
recursive enum values, overflow and index traps mid-recursion with
`defer`, the depth boundary (`sum(9998)` passes, `sum(9999)` traps),
unbounded recursion, a timeout observed only at the tail edge, and
functions that must keep their calls.

The differential tests compare console output, diagnostic code, message,
span and backtrace with the legacy evaluator. A direct VM entry test also
compares the original and converted function at overflow and depth failure.

## Measurements

Median of seven debug-profile runs on macOS arm64 (repeat the measurements test with the filter `measurements`). Each time includes one VM
compilation and 200 invocations of `run()`, excluding optimization. Values
compare unoptimized Core with the default pipeline. Timings vary with load.
Calls and resource allocations count static IR instructions. Dump size
counts UTF-8 bytes. No heap profiler was used.

| Workload | Blocks | Instructions | Calls | Resource allocations | Dump bytes | Compile + execute (ns) |
| --- | --- | --- | --- | --- | --- | --- |
| positive(8) | 2 → 2 | 4 → 3 | 1 → 0 | 0 → 0 | 450 → 406 | 342,750 → 129,000 |
| sum(400, 0) | 5 → 6 | 9 → 8 | 2 → 1 | 0 → 0 | 903 → 964 | 58,365,292 → 8,929,958 |

The sum kernel itself goes from one recursive call site to zero. The
wrapper still calls it once. Its extra entry block costs 61 dump bytes.

### Native AOT self tail loops (#587)

Linux x86-64, debug-profile compiler, Cranelift object linked with the
`-O3` runtime. `min stack` is the smallest `ulimit -s` that runs
`println(sum(n, 0))`, found by bisection to 1 KiB. Repeated runs vary by
up to 4 KiB with the process environment. The real-call columns use Stage 2
output with `SHIKI_OPT_DISABLE=tail-rec` and the Stage 0 native build.

| n | tail loop | Stage 2 real calls | Stage 0 real calls |
| ---: | ---: | ---: | ---: |
| 100 | 16–20 KiB | 20 KiB | 17–19 KiB |
| 1,000 | 16–20 KiB | 92 KiB | 88–92 KiB |
| 5,000 | 20 KiB | 403 KiB | 401–404 KiB |
| 9,998 | 19–20 KiB | 792 KiB | 790–793 KiB |

Real calls cost about 80 bytes of stack per logical frame. The loop stays
at the process baseline, so `sum(9000)` runs within a 64 KiB stack. The
CLIF of the loop has no call to the function itself. The back edge stores
the call-site row, calls `shiki_rt_enter` and jumps to the loop header
with the new arguments as block parameters.

Timing uses 2,000 iterations of `sum(9000, i)` plus `swap(9001, "ab", "c")`,
36,002,000 logical calls in total. Over five runs, the tail loop took
0.21–0.22 s with 2.5–2.7 MiB peak RSS. Real calls took 1.24–1.31 s with
9.0–9.1 MiB. The #598 benchmark rows are recorded once that harness lands.
