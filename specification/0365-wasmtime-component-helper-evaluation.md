# ADR 0365 — Evaluation of a Wasmtime component helper

- **Status:** Proposed. Recommends the packaging for
  [#674](https://github.com/ks250206/shiki-lang/issues/674) and
  [#676](https://github.com/ks250206/shiki-lang/issues/676)
- **Date:** 2026-12-23
- **Issue:** [#670](https://github.com/ks250206/shiki-lang/issues/670)
  (Phase 16.3a)
- **Extends:** [ADR 0364](0364-component-model-wit-first-and-interop-boundaries.md),
  section 7
- **Prototype and commands:**
  [benchmarks/component_helper_eval](../benchmarks/component_helper_eval/README.md)

## Decision

1. Run general components in a **separate, opt-in helper program** (option A).
   Do not link Wasmtime into `shiki-cli` or into a shared library.
2. Keep the helper **alive for a session**. Load each component once and give
   every `Wit.call` a fresh store and instance.
3. The interpreter (#674) and Native AOT (#676) start the same program. The
   parent's half does not need Wasmtime.
4. Every control of ADR 0364 can be enforced, with the settings and changes
   [below](#limits-for-674). The GC heap cap is real, but it is not a separate
   setting in Wasmtime.

Nothing changes for users yet. The default CLI, its lockfile and the Wasmi
path are untouched.

## What ran

Wasmtime 52.0.1, the newest release on crates.io on this date, with Cranelift,
Wasm GC, typed function references and exception handling. The `shiki` of
`12f42aed` built the input.

| Case | Result |
| --- | --- |
| Shiki records, lists, `result`, `option`, variants, integers, floats and text | Correct values. The Wasmi path rejects the same file: `rec group usage requires gc proposal`. |
| Wrong argument types | An error. The session continues. |
| World-level `TypeBounds::Eq` imports (`point`, `shape`) | Instantiate with an empty linker |
| Instance import that contains only such types, from `use types.{point}` | Instantiates with an empty linker. Nothing is defined for it. |
| The Shiki component exported as `eval:geometry/shapes@0.1.0` | `…@0.1.0#scale` works. `scale` and the name without a version are not found. |
| Shiki component connected to a hand-written consumer | Works, with a list and a record crossing between the two Core modules |

`wac-graph` 0.12.1 made the last two components. Its `plug` operation failed
on the same pair with `type not valid to be used as import`: it instantiates
the consumer first, and `shape` then refers to a `point` without a name.
Instantiating the library first works. #678 must expect this.

## Security results

Each row has a test that trips the control. All 31 tests passed.

| Control | Input | Result |
| --- | --- | --- |
| Fuel | A Shiki loop | Same error each time. Fuel use of a normal call is also repeatable. |
| Fuel in one instruction | `memory.fill` of 16 MiB in a loop | Stopped. Wasmtime charges for each byte. |
| Fuel in initialization | 4 MB data segment, 1M fuel | Stopped |
| Linear memory | Grow to 32 MiB, then one page more | Allowed, then refused |
| Whole store | Three Core instances of 32 MiB | The third is refused at 64 MiB |
| Counts | 33 instances, 9 memories, 9 tables, 4,097 elements | Refused |
| One memory and one table per module | Two of each, also imported | Rejected before compilation |
| GC heap | Reachable structs. Shiki code too, with more fuel. | Refused at 32 MiB |
| Data in | 65,537 bytes | Rejected |
| Data out | 80,008 bytes, and a claimed list of 33 MB | Rejected. The second takes 0.9 ms, because lifting itself is limited. |
| Start functions | In the module, and two components deep | Rejected before compilation |
| Imports | Function, resource, module, component, instance with any of these, `Eq` of a resource | Rejected before compilation |
| Values, asynchronous and resource built-ins | One each | Rejected before compilation |
| Exports | A function that was not granted | Rejected by the helper too |
| Stack | Shiki recursion, 1,000,000 deep | `call stack exhausted`. The helper survives. |
| Module size | 4 MiB + 1 byte | Rejected |
| Compile time | 3.6 MB module, 100 ms allowed | The parent kills the helper |
| Compile memory | Job object of 64 MiB | The helper dies with `0xC0000409`. The parent reports it. |
| Timeout and cancellation | Endless loop with more fuel, and a loop of collections | Stopped by an epoch tick. A late cancellation does not reach the next call. |
| Parent exits | Closed stdin | The helper exits |

The helper is started with an empty environment and only its pipes. It still
has the operating system rights of the user. An OS sandbox was not evaluated.

## GC heap findings

* **The knob is the store's `ResourceLimiter`.** Growth of the GC heap calls
  `memory_growing`, the same callback as linear memory. `StoreLimits` with
  `memory_size(32 MiB)` therefore caps both.
* **The callback does not say which one grows.** Two different caps for GC and
  linear memory are not possible today. `Store::gc_heap_capacity` reports the
  GC heap alone, after the fact.
* **`Config::gc_heap_reservation` is not a cap.** With a reservation of 32 MiB
  and no limiter, the heap grew to 128 MiB. `gc_heap_initial_size` does not
  limit it either.
* **A cap of 32 MiB is not 32 MiB of live data.** The heap doubles, and a
  refused doubling is not retried with less.

| Collector | Initial size | Heap when refused | Live data that fits |
| --- | ---: | ---: | ---: |
| Copying (default) | 0 (default) | 24 MiB | 11.9 MiB |
| Copying | 1 MiB | 32 MiB | 15.9 MiB |
| Reference counting | either | 32 MiB | 31.9 MiB |

  The copying collector uses half of its heap at a time. Use an initial size
  that is a power of two. Reference counting does not free cycles. The rustdoc
  of 52.0.1 still calls the copying collector "not yet functional", although
  it is the default. Shiki output ran correctly on both.
* **Collections cost no fuel.** 10 million fuel lasted 2.9 ms in an empty loop
  and 1.39 s in a guest that keeps about 10 MB alive while it allocates. Fuel
  makes a result repeatable. Only the timeout bounds time.

## Measurements

Windows 11, x86-64, 24 logical processors, Rust 1.100.1. Medians. The Shiki
component has 15,694 bytes. Other builds ran on the machine at times.

### Latency

| Step | Time |
| --- | ---: |
| Start the helper and shake hands | 4.1 ms |
| **One-shot:** start, check, compile, call | **41.7 ms** |
| Load into a running helper (check and compile) | 33.4 ms |
| **Session:** call with a variant of two records | **54 µs** |
| Session: 65,000 bytes of text in and out | 1.03 ms |
| Empty round trip through the pipes | 21 µs |
| Same call inside a process, fresh instance | 33 µs |
| Same call inside a process, instance reused | 4 µs |

A session call is about 770 times faster than a one-shot call. Compilation is
80% of the one-shot time. The structural check takes 0.14 ms.

Two compiler threads reduce compilation from 33.5 to 18.1 ms. Without
optimization it takes 26.9 ms. The prototype optimizes and uses one thread:
Rayon takes every processor by default, and the empty environment hides
`RAYON_NUM_THREADS` from it.

### Memory of the helper

| State | RSS | Peak commit |
| --- | ---: | ---: |
| Idle, after the handshake | 4.5 MiB | 0.8 MiB |
| After loading and thousands of calls | 11.1 MiB | 3.8 MiB |

### Compilation of hostile input

| Module | Time | Peak commit |
| --- | ---: | ---: |
| 500 functions, 3.6 MB | 0.76 s | 44 MiB |
| One function, 0.37 MB | 0.09 s | 86 MiB |
| One function, 1.0 MB | 0.24 s | 270 MiB |
| One function, 3.2 MB | 0.79 s | 952 MiB |

The size of the largest function decides the memory, not the module size.

## Packaging options

| | A. Helper program | B. In `shiki-cli` | C. Shared library |
| --- | --- | --- | --- |
| Added to `shiki` (66.7 MB) | 0 | 12.2 MB (+18%) | 0 |
| Separate file | 13.1 MB, or 9.1 MB with LTO | None | 13.0 MB, or 8.8 MB with LTO |
| Packages added to the main lockfile | 0 | 53 | 0 |
| Clean build | 174 s, only for those who build it | Paid by everyone who builds `shiki` | Not measured separately |
| Rebuild after a change to `main.rs` | 1.3 s | 39.5 s (36.3 s before) | Not measured |
| One-shot call, with the start of `shiki` (4.9 ms) | 46.6 ms (sum) | 42.8 ms | Not measured |
| Repeated call | 54 µs | 33 µs | 33 µs plus the C boundary (not measured) |
| Compilation that takes too long | Kill the helper | Cannot be stopped | Cannot be stopped |
| Engine abort or out of memory | The parent returns `Err` | Ends the user's program | Ends the user's program |
| Used by Native AOT | Same program | Needs `shiki` or a second copy | One library for each target |

Stripping changes nothing on MSVC, where symbols are in a separate file.

B and C save about 20 µs for each call and 4 ms once. They cannot provide two
controls that ADR 0364 requires: a limit on compile time and one on compile
memory. Exceeding the second one ended the process in the test.
That decides against both, before size is considered.

## Limits for #674

| Setting | Recommendation |
| --- | --- |
| Session | One helper for each run of a program, started at the first use. Restart after a kill. |
| Store | Fresh for each `Wit.call`. Resource sessions (#679) are the exception. |
| Linear memory and GC heap | 32 MiB each, by one limiter. `gc_heap_initial_size` 1 MiB. |
| Whole store | 64 MiB, 32 instances, 8 memories, 8 tables |
| Data | 64 KiB, checked on values. Also set `Store::set_hostcall_fuel`, which defaults to 128 MiB. |
| Module | 1 MiB at first, instead of 4 MiB |
| Process memory | 512 MiB: a job object on Windows, a cgroup or rlimit elsewhere |
| Fuel | 10 million is low. A counting loop in Shiki uses it up before 1,000,000 steps. Let the policy raise it, and keep the timeout mandatory. |
| `memory_init_cow` | Off. Fuel for data segments otherwise depends on the host. |
| Backtraces | Off. They put code offsets in error texts. |
| Compiler threads | One |
| Build | LTO, one codegen unit, `panic = "abort"`, stripped |
| Lockfile | Separate, and added to `scripts/audit.py`, which reads only the root one |

#674 also needs a binary value format and the comparison with the WIT in the
parent. It must choose between the newest Wasmtime and the LTS line 48, which
was not tried here, and measure Linux and macOS.

For #676, `shiki_host_v2_component_*` belongs in the host provider and starts
the same helper. The helper writes the error text, so both callers return the
same one.

## Clarifications to ADR 0364

| ADR 0364 | Finding |
| --- | --- |
| "GC heap: a separate cap" | Enforceable, but Wasmtime applies one value to each linear memory and to the GC heap. State it as the size of the heap, not of live data. |
| "#670 must confirm how the locked engine instantiates" type-only instances | Confirmed. The linker needs no entry. |
| `TypeBounds::Eq` is allowed | Only for value types. Reject `Eq` of a resource as well. An instance with no exports at all passes the rule and Wasmtime. |
| "One memory … per Core instance" | Holds for guests. The engine must still enable multi-memory, because Wasmtime's own adapters between composed components use two memories. |
| Fuel includes initialization | Confirmed. It does not include collections. |
| "Module size: #670 sets the limit" | 1 MiB, together with a process memory limit |
| No start function, also nested | Confirmed for Core and component start sections |

## Alternatives rejected

* **One process for each call.** It repeats 33 ms of compilation.
* **A cache of native code.** ADR 0364 forbids accepting it from users, and a
  session already avoids the repetition.
* **The installed `wasmtime` command.** It starts a process for each call, does
  not apply our import check, and its version varies. ADR 0364 also excludes a
  search in `PATH`.

## Not covered

Linux, macOS and Arm; an OS sandbox; resources, `flags` and handles;
concurrent calls in one helper; Wasmtime 48; and components larger than the
fixture that Shiki itself generated.
