# 0432 — WasmGC clocks and async execution

Accepted 2026-12-26 for #792. Extends [ADR 0290](0290-wasmgc-browser-and-edge-host-interop.md)
and [ADR 0367](0367-wasm-core-lowering-and-ownership.md).

## Decision

The direct `--target wasm-gc` emitter registers the two clock reads alongside
the existing portable operations. Only reachable reads import a clock. The
compiler continues to check `Async` and `Clock` before lowering. Both reads
are synchronous at the Wasm boundary and return a Shiki
`Result[Int, String]` immediately. In Shiki source these are async host
operations. Use `await` in an async function, including when timing an
ordinary synchronous function.

```shiki
fn square(n: Int) -> Int { n * n }

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let start = await Clock.monotonic_nanos()?
  let value = square(7)
  await Task.sleep(2)?
  assert await Clock.monotonic_nanos()? >= start
  println(value)
  Ok(())
}
```

A bare read in a synchronous Shiki function still produces `SHK-E002`.
The change adds no implicit `await`, host service bundle, or substitution
handler for `Clock.handle`. WASI commands and WIT component and browser
libraries keep their own import selection. Runtime ABI v3 (80-byte header,
48-byte slot), Slot ABI v3, Provider ABI v1 and Host ABI v2 are unchanged.

## Node and browser contract

Both the Node worker and a browser use the [portable ES module](../crates/shiki-cli/src/backend/wasmgc/host.mjs).
Given a byte buffer or compiled module, an embedder can use

```js
const result = await run(source, {
  permissions: { async: true, clock: true },
  stdout: text => output.append(text),
  signal: controller.signal,
});
```

For a retained instance use `await loaded.host.main()` after `instantiate`.
Raw `instance.exports.main()` is available only for modules without a
timer import. A timer module calls the host's entry check before resetting
the Wasm stack budget. It rejects raw entry, even while idle, with
`SHK-B002`. The host also rejects a second call during execution. A new
call after a guest trap starts with a clean trap report. Separate instances
have separate clock origins and pending timers.

| Import | Wasm signature | Semantics |
| --- | --- | --- |
| `shiki:clock.monotonic_nanos` | `() -> i64` | Non-decreasing nanoseconds since the first read on this host |
| `shiki:clock.now_millis` | `() -> i64` | Unix epoch milliseconds, subject to wall clock adjustments |
| `shiki:async.wait` | `(i64) -> ()` | Yield the root driver for the next deadline, in milliseconds. The import exits the current call through a private JS token. |
| `shiki:async.wait_nested` | `(i64) -> ()` | Wait the specified milliseconds with a live Wasm stack using WebAssembly Promise Integration (JSPI). |

The i64 values cross as BigInt. `Date.now()` supplies safe integer
milliseconds. `performance.now()` supplies fractional milliseconds. Subtract
the origin, convert whole milliseconds to BigInt before multiplying by
1,000,000, round the fractional part to the nearest nanosecond and retain the
greatest sample. Equal samples are legal. Browser precision limits still
apply. Invalid readings and signed overflow are host errors. A denied CLI
read returns `-1n` without sampling time. Wasm turns this into
`Err("permission denied: Clock.<operation>")`. An unhandled `Err` from
`main` follows the existing `SHK-R011` path.

`requiredCapabilities` reports `clock` for the clock namespace, and `async`
for either namespace or the `shiki.async` marker on a direct async entry.
The marker covers async functions whose awaits all complete immediately.
The portable loader requires explicit boolean grants before linking, even
with custom imports. Missing or denied grants produce `SHK-B002`. Ordinary
synchronous modules need neither permission. Embedders that strip custom
sections lose the pure async entry annotation. The host imports themselves
remain discoverable.

The CLI authorizes the checked task executor, as it already does for
channels and joins. The policy schema has no Async field. As on the
interpreter, running without a policy allows clock reads. Both
`run --policy FILE` and `policy check --target wasm-gc --policy FILE`
accept a JSON object with only an optional boolean `clock`. The empty
object and `false` deny reads. Malformed or unsupported grants produce
`SHK-I005` on execution and `target_policy_invalid` during policy checking.
The worker receives the decision separately from the module.
Building a module embeds no grant. Sleep retains its existing duration
checks and is independent of the grant to read timestamps.

## Scheduling, cancellation and traps

The [Core coroutine](0351-native-core-coroutines.md) and
[task executor](0352-native-task-executor.md) already implement nested
awaits, joins, cancellation, `?` and cleanups. An immediate await needs no
JS round trip. A suspending entry runs as the only child of the generated
root driver. Group kind 6 marks this driver only on WasmGC.

When the ready queue is empty and a sleeper is armed, the root records the
earliest logical deadline and yields between polls. The host catches its own private
suspension token and starts a timer. The host waits on one Promise and rechecks the
monotonic deadline after `setTimeout` in case of an early wakeup. The delay
fits in 0 through 10,000 milliseconds by the executor's sleep limit. A
Promise continuation re-enters the synthetic driver, which sees its blocked
root, skips spawning and configuring the group again, and fires due timers.
No user expression runs twice. This path needs no JSPI.

An async closure or a function value can enter a nested `Task.run` on a
live Wasm stack. When such a group reaches an idle wait with a sleeper
armed, it must preserve the caller and the shared deadline queue. For
timer modules that can make this call the host wraps `main` with
`WebAssembly.promising` and `wait_nested` with `WebAssembly.Suspending`.
The import uses the same cancellable timer. Only after it resolves does
Wasm advance the shared clock and fire due timers, including a sibling's
earlier deadline. Without JSPI an actual nested wait fails with `SHK-B002`.
Use a direct call to a named async function on these hosts. No path blocks
the browser thread or skips time for a sleeping sibling.

The executor retains ordered ties, disarms losing tasks and runs their
cleanups. A timeout with no sleeper still advances logical time directly.
The source-tree CLI retains its original Core scheduler for programs it
already lowers, including sleep-only programs. It can invoke the direct
emitter for clock reads. Host cancellation via AbortSignal clears the
outstanding timer, detaches its listener and rejects the Promise. It abandons
execution of that instance and does not run guest cleanup code. Normal
completion also clears the timer and listener. Guest traps keep the
executor's stored reports, including a failure delivered after suspension.

## Call depth review

Keep the [ADR 0290](0290-wasmgc-browser-and-edge-host-interop.md) frame
protocol. The JS stack stores source site IDs as well as counting calls.
It pushes a nonnegative site, pops on -1, reports depth on -2 and truncates
to the saved depth on -3 minus that depth. Entry resets the stack. Poll
boundaries save and restore depth around both normal and exceptional exits.
Only a root timer yield unwinds the generated driver. Re-entry reconstructs
it before polling the saved task. JSPI preserves the live frames and budget
for a nested wait.

When the module imports `shiki:async.wait_nested` and JSPI is available,
`WebAssembly.promising(main)` uses a secondary stack from entry, even on
paths that never sleep. A larger worker stack does not enlarge that stack.
V8 defaults to 984 KiB on Node.js 26.15.1. The host caps the caller's
`stackSize` or the measured estimate at 768 KiB to leave headroom for
engine variation. After reserving 128 KiB for host callbacks and 32 KiB
for guest cleanup, `__shiki_stack` allows at most 608 KiB for guest frames.
A smaller estimate still wins. Ordinary entries, including those with only
root timer waits, keep their thread stack budget.

WASI counts in-module using the word at memory offset 24. WasmGC already
uses globals for the stack byte budget. Moving only the count into another
global would leave the per-call site traffic and introduce a second value to
restore on exceptions, tail calls and resumption. Defer that work until site
storage and the exact `SHK-R005` backtrace can move together. The 10,000
logical call limit and the independent engine stack guard stay in force.

## Verification

One Stage 2 capture produced 6,494 Core functions against the 8,192 limit.
Both the source-tree CLI and Stage 2 checked the compiler. Node.js 26.15.1
ran the portable ES module and CLI worker. Wasmtime 52.0.0 ran the WASI
regressions. Browser library checks used the Node harness.

The unmodified `benchmarks-shiki` inputs at `5c9e6c6` built directly with
Stage 2 using `--target wasm-gc --pipeline core --no-cache`. Node output
matched the suite's expected files after its standard normalization of
timing, implementation names, ratios and finite-difference error text.

| Program | Module bytes | Check |
| --- | ---: | --- |
| wasm_micro | 13,939 | 22938602, 9, 12.614874, 148933 |
| SciMark | 51,132 | Five kernels and composite score |
| julia_micro | 32,807 | Seven kernels and built-in assertions |
| ADBench | 154,771 | Objectives -17.4362, 31.2320, 0.0012 and HVP entries -1.1986, 0.1098 |
| FASTA | 23,076 | 508,411 bytes |
| reverse_complement | 40,201 | 508,411 bytes |
| k_nucleotide | 54,449 | Frequency tables and counts |
| regex_redux | 37,067 | Match counts and lengths |
| db-benchmark | 179,726 | One million rows and all query summaries |

A separate entry exercised the SciMark functions with fixed inputs. It
returned 3.0703125 for 1,024 Monte Carlo samples, [13, 20] for sparse
multiplication, LU rows [4, 6] and [0.5, 1] with pivots [1, 1], SOR
center 3 and FFT round trip [1, 2, 3, 4]. Separate output-only builds
printed the entire FASTA and reverse complement at N = 50,000. Both
matched the Python references byte for byte. The reverse complement
also matched the SHA-256 in [ADR 0427](0427-wasm-linear-array-growth-and-char-offset.md).

An additional CLBG pidigits build at N = 10,000 succeeded, but execution
exceeded the 600-second limit. At N = 1,000 all digits matched Python.
The full-size pidigits result remains unverified.

The first review run passed all 91 targeted tests. These comprised 44
WasmGC tests, 17 self-hosted async tests, five self-hosted web tests,
18 policy CLI tests, four browser interop tests, direct Preview 1,
Preview 2 policy enforcement and interpreter parity for recursion traps.
The async cases cover denied and malformed policies, unawaited reads,
nested waits, repeat entry, cancellation, and cleanup following
`SHK-R002`, `SHK-R005` and `SHK-R011` after a timer. The seed and direct
emitters both mark immediate async entry points. Rust and Shiki formatting,
targeted Clippy with warnings denied, the Stage 0 freeze, specification
links and whitespace checks passed.

The host tests check the elapsed time of a closure and a function value,
both orders of sibling deadlines, cancellation, raw re-entry, recovery
after a guest trap and the no-JSPI path. The Node benchmark harness
matched the interpreter on repeated calls. The WasmGC size budgets
record 1,127 bytes for `async_direct` and 12,947 for `async_tasks`, with
the original tolerances.

The matrix runner grants the executor permission and passes the clock
decision separately. Targeted measurement with an external Stage 2
matched the interpreter on all 22 previously passing WasmGC commands
with async entries and both clock policy variants, including the denial
diagnostic and its source span. The historical report keeps its original
measurements and records the original runner digest under
`harnessRevalidation.measurementHarnessSha256`. The current harness pin
covers this targeted revalidation. A full matrix rerun belongs to integration.

The route, size and output gate passed for all seven cases on three
targets. It verified 19 modules or components and the two expected HTTP
refusals. The matrix report check and all 109 matrix harness tests passed.

### JSPI stack regression

With a 256 MiB worker and a declared stack of 255 MiB, Node.js 26.15.1
previously raised a raw `RangeError` before guest cleanup. Both small
frames and frames with 20 live `i64` locals reproduced this before a
nested sleep and after resumption. With the cap, all four cases reported
`SHK-R005` and ran the pending `defer` exactly once. Finite recursion
with input 256 returned 257 and 6401 respectively. The host tests also
verified a 352 KiB guest budget for a 512 KiB caller stack and the
unchanged budget for ordinary entries.

The follow-up run reused Stage 2 and passed 72 tests. These covered
44 WasmGC cases, 18 self-hosted async cases, five self-hosted web cases,
four browser interop cases and recursion trap parity with the interpreter.
The four JSPI overflow cases also passed with V8's baseline compiler
alone and with the baseline compiler disabled.
