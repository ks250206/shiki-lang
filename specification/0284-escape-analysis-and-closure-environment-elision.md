# 0284 — Escape analysis and closure environment elision

Proposed for [#478](https://github.com/ks250206/shiki-lang/issues/478), [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 2b, 2026-12-19.

## Decision

After [closure conversion](0267-closure-conversion-and-environments.md), a local lambda still has a private lifted body, an environment and a closure handle. A loop can use this handle thousands of times without exposing it. Run `escape-analysis` after unreachable-block elimination and before dead-value elimination in the [pass manager](0276-core-ir-pass-manager-const-fold-and-dce.md). Native JIT and development AOT run the same escape pass on freshly lowered native Core before ABI planning. Their lower-level APIs that consume already verified IR still compile exactly the supplied program.

Both paths require `ir::verify` before and after transformation. Set `SHIKI_OPT_DISABLE=escape-analysis` (alias `escape`) or disable all passes with `all`. The `dce` group remains independent. Static `@no_alloc` checking precedes these passes.

## Proof and rewrite

The use lattice is unused < call-only < escaping. Join takes the maximum. Count every SSA operand across the function, including unwind handlers and all exit operands. A closure is call-only if at least one use exists and the count equals the number of calls with that value as the closure target. A simultaneous argument use fails this test. Leave unused values to DCE.

* Returns, aggregate and array construction, updates, pushes, nested captures, trait boxing, effect arguments and arguments to any callee escape. So do all edge arguments, including switch cases, even when incoming targets coincide. A cleanup call is eligible under the same rule as any other call.
* Require a single environment construction for that lifted lambda and a single use of the environment by its matching closure. Reject shared ABIs, including direct callers, method tables and other environment type references. Leave named function adapters intact.
* Require the canonical ordered entry projections to be the only uses of the hidden parameter. Limit captures to Int, Bool and Unit. Native checks environment depth at construction, so dropping the allocation for potentially deep fields could remove a depth failure. Remaining cases keep the normal heap representation. There is no separate stack allocation or speculative target dispatch.

Reuse the private function ID. Replace the hidden parameter with the projection definitions, preserving their order and SSA uses. At every call prepend the original capture operands to the argument list and select the direct target. This preserves capture-time snapshots, including in cleanup handlers. Remove the two constructors and projections and compact affected functions after all rewrites. No new shiki-core v1 instruction, runtime ABI or self-hosted parser change is required.

The signature's item, source spans, effects, call sites and frame count survive. Clear lifted status and capture layout together. An internal direct-lambda flag survives optimizer rebuilds so the VM still checks closure depth at the call site before pushing the frame. The recursion test compares SHK-R005, message, span and backtrace against legacy. The UTF-8 division test compares full frames and cleanup output across legacy, Core, JIT and AOT.

Eliminating resource operations can avoid arena exhaustion. For the escaping chain in `deep.shiki`, the VM still reaches its 65,536-environment arena limit first. Native reaches the 100,000 value-depth limit and frees all 100,000 allocated owners. Both report SHK-R005 with their respective original messages. The Core VM still rejects array elements of function type. Native tests store, retrieve and invoke them.

## Measurements

Local arm64 macOS sample, debug host, `tests/escape/loop.shiki`. One environment captures two integers before 10,000 calls. The program checks the sum against 100,000,000. Columns compare disabling only escape analysis with default settings.

| Metric | Disabled | Enabled |
| --- | ---: | ---: |
| Core instructions | 24 | 20 |
| Core resource operations | 2 | 0 |
| Core semantic trap operations | 7 | 7 |
| Core dump bytes | 2,197 | 1,992 |
| VM arena entries created | 1 | 0 |
| VM execution | 5.975 ms | 4.740 ms |
| JIT allocations / frees | 1 / 1 | 0 / 0 |
| JIT function code bytes | 2,608 | 2,304 |
| JIT execution | 3.577 ms | 3.174 ms |
| AOT allocations / frees | 1 / 1 | 0 / 0 |
| AOT Mach-O __text bytes | 18,032 | 17,776 |
| AOT executable bytes | 53,384 | 53,240 |
| AOT process wall time | 6.800 ms | 6.344 ms |

The VM counter records actual insertions into its environment arena. The two Core resource operations correspond to one native owner because the closure retains the environment. Native counts cover runtime owners only. JIT size sums Cranelift code buffers. AOT includes linked runtime code. VM and JIT timings are medians of 11 calls after one warm-up, excluding compilation. AOT is the median of 21 launches after one warm-up, including process startup. Timings vary with host load and are observations, never test thresholds.

## Reproduction

Run at the repository root on a supported native host. Use the same output paths for size comparisons on macOS because signing metadata can affect file size.

```sh
cargo test -p shiki-interpreter --lib local_environment_allocations
cargo test -p shiki-interpreter --test ir_opt_escape
cargo test -p shiki-interpreter --test ir_opt_escape loop_allocations -- --nocapture
cargo test -p shiki-cli --test native_object local_closure_counts_and_trap_frames
cargo build -p shiki-cli
src=crates/shiki-interpreter/tests/escape/loop.shiki
for mode in escape-analysis none; do
  SHIKI_OPT_DISABLE=$mode SHIKI_NATIVE_COUNTS=1 target/debug/shiki run "$src" --target jit --pipeline core
  SHIKI_OPT_DISABLE=$mode target/debug/shiki build "$src" --target native --pipeline core -o "/tmp/478-$mode"
  SHIKI_NATIVE_COUNTS=1 "/tmp/478-$mode"
  size -m "/tmp/478-$mode" | grep 'Section __text'
  wc -c "/tmp/478-$mode"
done
python3 - <<'PY'
import statistics, subprocess, time
for mode in ("escape-analysis", "none"):
    samples = []
    for _ in range(22):
        start = time.perf_counter_ns()
        subprocess.run(["/tmp/478-" + mode], check=True)
        samples.append(time.perf_counter_ns() - start)
    print(mode, statistics.median(samples[1:]) / 1e6, "ms")
PY
```
