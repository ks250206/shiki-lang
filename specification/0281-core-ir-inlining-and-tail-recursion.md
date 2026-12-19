# 0281 — Core IR inlining and tail recursion

Proposed, 2026-12-19. Tracks [#477](https://github.com/ks250206/shiki-lang/issues/477)
in [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 2b.
Extends [ADR 0276](0276-core-ir-pass-manager-const-fold-and-dce.md).

## Decision

Run `inline`, `tail-rec`, `const-fold`, `unreachable-blocks`, then
`dead-value-elim`. Verify the input and each enabled pass's output. Use
`SHIKI_OPT_DISABLE=inline` or `SHIKI_OPT_DISABLE=tail-rec` independently,
or `SHIKI_OPT_DISABLE=inline,tail-rec` for the previous pipeline. `tco`
is an alias for `tail-rec`. Both passes retain all function IDs and signatures.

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
operations and unwind handlers in a tail loop. The dump, borrow analysis,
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

## Reproduction

```sh
cargo test -p shiki-interpreter --test ir_opt_inline_tco -- --nocapture
cargo test -p shiki-interpreter --test ir_opt --test ir_cleanup --test ir_phase1c --test ir_vm --test guide
cargo test -p shiki-cli --test selfhost_ir
cargo test -p shiki-cli --test suite pipeline_fallback
```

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
