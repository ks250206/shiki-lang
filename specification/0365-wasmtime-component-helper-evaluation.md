# ADR 0365 — Evaluation of a Wasmtime component helper

- **Status:** Accepted. Recommends the packaging for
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
| A grant for `acme:store/kv@1.0.0#scale`, component exports `@1.2.0` | Rejected, but only by our own check. See [below](#grants-and-versions). |
| Shiki component connected to a hand-written consumer | Works, with a list and a record crossing between the two Core modules |

`wac-graph` 0.12.1 made the last two components. Its `plug` operation failed
on the same pair with `type not valid to be used as import`: it instantiates
the consumer first, and `shape` then refers to a `point` without a name.
Instantiating the library first works. #678 must expect this.

## Security results

Each row has a test that trips the control. "More fuel" marks tests that raise
the budget so that another control acts first.

| Control | Input | Result |
| --- | --- | --- |
| Fuel | A Shiki loop | Same error each time. Fuel use of a normal call is also repeatable. |
| Fuel in one instruction | A single `memory.fill`, 1M fuel | 900,000 bytes cost exactly 900,000 more than none. 1,000,001 bytes are stopped. |
| Fuel in initialization | 4 MB data segment, 1M fuel | Stopped |
| Linear memory | Grow to 32 MiB, then one page more | Allowed, then refused |
| Whole store | Three Core instances of 32 MiB | The third is refused at 64 MiB |
| Counts | 33 instances, 9 memories, 9 tables, 4,097 elements | Each refused with its own reason. One less is accepted. |
| One memory and one table per module | Two of each, also imported | Rejected before compilation |
| GC heap | Reachable structs. Shiki code too, with more fuel. | Refused at 32 MiB |
| Data in and out | Text, and lists of enums, variants and records just over 64 KiB | Rejected with the exact size. Just under is accepted. |
| Data claimed by the guest | A list of 33 MB | Rejected in about 1 ms, because lifting itself is limited |
| Core start functions | In the module, and two components deep | Rejected before compilation |
| Component start sections | One, in a unit test | The validator rejects it, because `value` types are off. With them on, our own check does. |
| Imports | Function, resource, module, component, instance with any of these, `Eq` of a resource | Rejected before compilation. The error lists each refused import. |
| Values, asynchronous and resource built-ins | One each | Rejected before compilation |
| Exports | A function that was not granted, or another version | Rejected by the helper too |
| Stack | Shiki recursion, 1,000,000 deep | `call stack exhausted`. The helper survives. Since #641, generated code counts its own stack and ends in an `unreachable` trap before that. |
| Module size | 4 MiB + 1 byte | Rejected |
| Compile time | 3.6 MB module, 100 ms allowed | The parent kills the helper |
| Compile memory | Job object of 64 MiB | An allocation fails and the helper aborts with `0xC0000409`. The parent reports both. With 256 MiB the same module compiles. |
| Timeout and cancellation | See [below](#timeout-and-cancellation) | |
| Parent exits | Closed stdin, idle and during a call | The helper exits |

The helper is started with an empty environment and only its pipes. It still
has the operating system rights of the user. An OS sandbox was not evaluated.

## Grants and versions

**Wasmtime looks up exports by compatible version, not by name.** Asked for
`acme:store/kv@1.0.0` or `@1.9.0`, `get_export_index` returns `@1.2.0`. This
breaks the rule of ADR 0364 that a grant names one version. The linker does the
same for imports. It is not an option that can be turned off.

#674 must compare the granted string with the literal names in
`Component::component_type`, whose `get_export` is exact, before it asks for an
index. The prototype does this for each call. A regression test shows both the
fallback of the engine and the rejection.

## Timeout and cancellation

Two mechanisms are needed, and the tests cover them separately.

| | Helper: epoch tick | Parent: clock and kill |
| --- | --- | --- |
| Stops | A running guest, also between collections | Anything, also compilation |
| The session | Continues | Is lost. All components must be loaded again. |
| Trusts | The helper and Wasmtime | Only the operating system |
| Shown by | An endless loop with more fuel, and a loop of collections | A call that waits behind a compilation |
| Bound in the test | The deadline, at most a few ms late | The deadline or cancellation plus 250 ms |

* The helper keeps a cancellation that arrives before its call begins, and does
  not run that call. Call numbers must increase for this. A cancellation of a
  finished call has no effect.
* The end of a call checks the clock again. A result that is ready after the
  deadline is not sent, even if the timer has not fired yet.
* The parent drops a result that arrives after the deadline, or after it
  cancelled. It waits for the deadline of the call, not for a fixed time.

The epoch alone is therefore not the guarantee that ADR 0364 asks for. It keeps
the session alive in the usual case. #674 needs the parent's half as well.

## What counts as data

The 64 KiB are canonical bytes without alignment padding, summed over all
parameters, or taken from the result:

| Type | Bytes |
| --- | --- |
| Numbers, `bool`, `char` | Their WIT width, 1 and 4 |
| `string`, `list` | 8, plus the contents |
| `record`, `tuple` | The sum of the parts |
| `option`, `result` | 1, plus the payload that is present |
| `enum`, `variant` | 1, 2 or 4 by the number of cases, plus the payload that is present |
| `flags` | 1, 2 or 4 by the number of labels |

The validator accepts at most 10,000 cases, so 4-byte discriminants cannot occur
in a component. Only the width function is tested for them. The Wasmi path counts
differently: it includes padding and omits the pointers of the outermost value.
#674 should use one unit for both engines.

`Store::set_hostcall_fuel` stops the lifting of huge results. Its unit is host
memory, where a record field of one byte costs more than 64. The prototype
allows 16 MiB. A limit near 64 KiB would refuse valid results.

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
* **A cap of 32 MiB is not 32 MiB of live data.** Wasmtime grows the heap to
  twice its size, or by what the allocation needs if that is more. When this is
  refused, it does not retry with less. The table was measured with blocks of
  64 KiB.

| Collector | Initial size | Heap when refused | Live data that fits |
| --- | ---: | ---: | ---: |
| Copying (default) | 0 (default) | 24 MiB | 11.9 MiB |
| Copying | 1 MiB | 32 MiB | 15.9 MiB |
| Reference counting | either | 32 MiB | 31.9 MiB |

  The copying collector uses half of its heap at a time. With an initial
  size of 1 MiB the heap doubled up to exactly the cap. A program that asks for
  larger blocks can still end below it. Reference counting does not free cycles.
  The rustdoc of 52.0.1 still calls the copying collector "not yet functional",
  although it is the default. Shiki output ran correctly on both.
* **Collections cost no fuel.** 10 million fuel lasted 3.5 ms in an empty loop
  and 1.38 s in a guest that keeps about 10 MB alive while it allocates. Fuel
  makes a result repeatable. Only the timeout bounds time.

## Measurements

Windows 11, x86-64, 24 logical processors, Rust 1.100.1. The Shiki
component has 15,694 bytes. Other builds ran on the machine at times. The files
in `results/` hold the numbers of this section and of the packaging table.

### Latency

Medians of 20 to 3,000 repetitions, except the last row, which is a mean of
3,000 calls.

| Step | Time |
| --- | ---: |
| Start the helper and shake hands | 4.1 ms |
| **One-shot:** start, check, compile, call | **41.5 ms** |
| Load into a running helper (check and compile) | 33.3 ms |
| **Session:** call with a variant of two records | **54 µs** |
| Session: 65,000 bytes of text in and out | 1.03 ms |
| Empty round trip through the pipes | 20 µs |
| Same call inside a process, fresh instance | 34 µs |
| Same call inside a process, instance reused (mean) | 5 µs |

A session call is about 770 times faster than a one-shot call. Compilation is
80% of the one-shot time. The structural check takes 0.14 ms.

Two compiler threads reduce compilation from 33.2 to 18.1 ms. Without
optimization it takes 26.9 ms. The prototype optimizes and uses one thread:
Rayon takes every processor by default, and the empty environment hides
`RAYON_NUM_THREADS` from it.

### Memory of the helper

One process each.

| State | RSS | Peak commit |
| --- | ---: | ---: |
| Idle, after the handshake | 4.5 MiB | 0.8 MiB |
| After loading and thousands of calls | 11.2 MiB | 4.0 MiB |

### Compilation of hostile input

One observation each.

| Module | Time | Peak commit |
| --- | ---: | ---: |
| 500 functions, 3.6 MB | 0.74 s | 44 MiB |
| One function, 0.37 MB | 0.09 s | 86 MiB |
| One function, 1.0 MB | 0.25 s | 270 MiB |
| One function, 3.2 MB | 0.77 s | 952 MiB |

The size of the largest function decides the memory, not the module size.

## Packaging options

Build times are one observation each, calls are medians.

| | A. Helper program | B. In `shiki-cli` | C. Shared library |
| --- | --- | --- | --- |
| Added to `shiki` (66.7 MB) | 0 | 12.2 MB (+18%) | 0 |
| Separate file | 13.1 MB, or 9.1 MB with LTO | None | 13.0 MB, or 8.8 MB with LTO |
| Packages added to the main lockfile | 0 | 53 | 0 |
| Clean build | 174 s, only for those who build it | Paid by everyone who builds `shiki` | Not measured separately |
| Rebuild after a change to `main.rs` | 1.3 s | 39.5 s (36.3 s before) | Not measured |
| One-shot call, with the start of `shiki` (4.9 ms) | 46.4 ms (sum) | 42.8 ms | Not measured |
| Repeated call | 54 µs | 34 µs | 34 µs plus the C boundary (not measured) |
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
| Session | One helper for each configured helper path of a policy, started at the first use. Restart after a kill. |
| Store | Fresh for each `Wit.call`. Resource sessions (#679) are the exception. |
| Linear memory and GC heap | 32 MiB each, by one limiter. `gc_heap_initial_size` 1 MiB. |
| Whole store | 64 MiB, 32 instances, 8 memories, 8 tables |
| Data | 64 KiB, in the unit [above](#what-counts-as-data). Also `Store::set_hostcall_fuel` of 16 MiB, instead of 128 MiB. |
| Exports | Compare literal names. Do not rely on Wasmtime's lookup. |
| Deadline | Epoch in the helper, and a kill by the parent after a grace period of 250 ms |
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

## Implementation in #674

The helper is [crates/shiki-component-helper](../crates/shiki-component-helper/README.md),
a workspace of its own. The [WIT guide](../docs/src/content/docs/en/guide/wit.md)
describes its use. These points were open or differ from the text above:

| Point | Choice |
| --- | --- |
| Wasmtime | 52.0.1, the version measured here. The LTS line 48 was not tried. |
| Process memory | The helper sets its own limit of 512 MiB before it reads any input: a job object on Windows, `RLIMIT_DATA` on Linux. Its parents then need no platform code. It refuses to run if the system rejects the limit. macOS has none that is enforced. On every system the allocator of the helper also stops at 512 MiB, which bounds validation and compilation. On macOS, mapped memory comes on top: the linear memories and GC heaps (64 MiB for each store) and the compiled code. |
| Handshake | The parent accepts one protocol, one version of Wasmtime and a reported limit of 1 byte to 512 MiB. A helper without a limit is refused. |
| Deadline | Reading the files, decoding, the look at the helper and its start run on a thread that the caller leaves at the deadline or a cancellation. A helper that starts later is killed. At most 32 of these threads exist at a time, and a call beyond that fails. One shared thread, started before the first helper, reaps the killed ones. The 250 ms before a kill are counted once, from the deadline or the cancellation, whichever is earlier. Neither the end of the output nor a long cleanup of the cancelled task extends them. The caller does not wait for the threads of the pipes. |
| Instances inside an imported instance | Accepted if they export only types and the component does not use them. WIT cannot describe them, so the parent removes them from the copy that it decodes. A component that uses one is refused. |
| `helper` with `..` | Refused. A symbolic link is followed, because the author of the policy chose it. |
| Policy | `engine`, `helper` (an absolute path) and `fuel` (up to 100 billion) in a `wit_modules` entry |
| Comparison with the WIT | In the parent, before the helper starts. It covers the called function and the identity of every type it uses. |
| Concurrent calls | They wait for each other. The wait counts towards the deadline. |
| Unit of data | The unit above for Wasmtime. Wasmi keeps its older count, so that existing calls do not change. |
| Values | Untyped bytes in the order of the types, described in `shiki-wit/src/wire.rs`. Every field has its declared type. `@serde(skip)` and the other `@serde` attributes that shape a document have no effect, because a call is no serialization. |
| Unix pipes | The thread that writes to the helper blocks `SIGPIPE`, and macOS turns it off for the pipe, so the action of the process stays as it is. The start of a helper and the start of a child by `Process` exclude each other, because macOS cannot create a pipe that is closed on exec from the beginning. |
| Native programs (#676) | The same parent, in the crate `shiki-wit`, behind an operation of the host provider ABI v2. A program without `Wit.call` links none of it. Without a `helper` path, the helper is beside the program. Native Core cannot pass an `EnumSet` or a fixed-width integer, so a program that does so stops with `SHK-B001`. Its `U64` holds the bits of an `F64` and compares as an `Int`, so it is refused too. |

The tests also pass on Linux (Ubuntu under WSL 2), where nothing was measured.
On macOS the code has only been compiled.

## Clarifications to ADR 0364

| ADR 0364 | Finding |
| --- | --- |
| "GC heap: a separate cap" | Enforceable, but Wasmtime applies one value to each linear memory and to the GC heap. State it as the size of the heap, not of live data. |
| "#670 must confirm how the locked engine instantiates" type-only instances | Confirmed. The linker needs no entry. |
| `TypeBounds::Eq` is allowed | Only for value types. Reject `Eq` of a resource as well. An instance with no exports at all passes the rule and Wasmtime. |
| "One memory … per Core instance" | Holds for guests. The engine must still enable multi-memory, because Wasmtime's own adapters between composed components use two memories. |
| Fuel includes initialization | Confirmed. It does not include collections. |
| "Module size: #670 sets the limit" | 1 MiB, together with a process memory limit |
| No start function, also nested | Confirmed for Core start sections. Component start sections are not valid while `value` types are off. |
| "A bare name never matches a function in an interface. There are no … implicit versions." | Wasmtime matches compatible versions. The helper must prevent it. |
| "Epoch interruption, then process termination" | Both are needed. Only the second covers compilation. |
| Data limit of 64 KiB | The unit was open. Section "What counts as data" defines one. |

## Alternatives rejected

* **One process for each call.** It repeats the compilation.
* **A cache of native code.** ADR 0364 forbids accepting it from users, and a
  session already avoids the repetition.
* **The installed `wasmtime` command.** It starts a process for each call, does
  not apply our import check, and its version varies. ADR 0364 also excludes a
  search in `PATH`.

## Not covered

Linux, macOS and Arm; an OS sandbox; resources, `flags` and handles;
concurrent calls in one helper; Wasmtime 48; and components larger than the
fixture that Shiki itself generated.
