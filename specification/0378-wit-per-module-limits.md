# ADR 0378 — Limits of `Wit.call` for each module

- **Status:** Accepted
- **Date:** 2026-12-24
- **Issue:** [#687](https://github.com/ks250206/shiki-lang/issues/687), part of
  [#682](https://github.com/ks250206/shiki-lang/issues/682)
- **Extends:** [ADR 0364](0364-component-model-wit-first-and-interop-boundaries.md),
  section 7, and
  [ADR 0365](0365-wasmtime-component-helper-evaluation.md#limits-for-674)

## Context

Every `Wit.call` had the same limits: 64 KiB of data in each direction, 32 MiB
of guest memory, 10 million fuel and a fixed module size. Only entries with
Wasmtime could raise the fuel. Numerical guests need more. The coordinates of
10,000 atoms are 240,000 bytes. One error for both directions, `WIT data exceeds
64 KiB`, also did not say what to change.

## Decision

An entry in `wit_modules` accepts four optional fields, with both engines, in
the interpreter and in Native AOT, for single calls and for sessions (#679).

| Field | Default | Maximum | Applies to |
| --- | ---: | ---: | --- |
| `memory_limit` | 33,554,432 | 268,435,456 (256 MiB) | Each linear memory, and the GC heap of Wasmtime |
| `fuel` | 10,000,000 | 100,000,000,000 | One call, or closing a session |
| `transfer_limit` | 65,536 | 8,388,608 (8 MiB) | All arguments together, and the result |
| `module_limit` | 4,194,304 (Wasmi), 1,048,576 (Wasmtime) | 16,777,216 (16 MiB) | The file |

1. **Omitted fields change nothing.** The two defaults of `module_limit` are
   those that the engines already had. `null` means omitted.
2. **A wrong value refuses the policy.** `0`, a negative number, a fraction, a
   string and a value above the maximum stop the program before `main`. No value
   is clamped. A native program without `Wit.call` links no provider and does not
   read these fields, as before.
3. **Limits belong to the entry.** Two entries for the same file do not share
   them. The helper keeps a compiled component for each set of limits.
4. **Each limit has its own error.** The parents and the helper take the text
   from `shiki-wit/src/wire.rs`, so the interpreter and native programs print
   the same.
5. **Guests stay without imports.** The limits give a guest more resources, but
   no new capabilities. `timeout_ms`, the counts of instances, memories and
   tables, and the 512 MiB of the helper process are not configurable.

### Errors

| Limit | Text |
| --- | --- |
| `fuel` | `WIT guest used up its fuel of N` |
| `memory_limit` | `WIT guest exceeded its memory limit of N bytes (refused growth to M bytes): …` |
| `transfer_limit` | `WIT input exceeds its transfer limit of N bytes`, or `WIT output …` |
| `module_limit` | `WIT module exceeds its module limit of N bytes` |

Wasm reports refused growth to the guest, which usually traps some instructions
later. The error therefore names the memory limit when growth was refused and
the call then failed for another reason than fuel, `transfer_limit`, the deadline
or a cancellation. This includes a result that points outside of the memory. The
end of the text is that other reason, and comes from the engine. A guest that
continues without the memory succeeds. With Wasmtime, the parent checks after the
helper has answered that numbers are finite, and that error keeps its text.

These texts replace `WIT data exceeds 64 KiB`, `WIT file too large` and the
engines' own messages about fuel.

## Implementation

| Part | Choice |
| --- | --- |
| Wasmi | It has no asynchronous interruption, and 100 billion fuel would run for minutes. The guest gets its fuel in slices of 10 million. The parent looks at the deadline and the cancellation before it compiles, before the guest starts, between two slices, and before it returns the result. A call with the default fuel has one slice, so it can end late, but then it returns the timeout. |
| Wasmtime | The limits are sent to the helper with the component. The helper checks their range again, and that of `fuel` and `max_resources` in each request. The protocol is `shiki-component-helper/3`, and the parent refuses another version. |
| Memory of a store | `memory_limit` plus at most 32 MiB, and at most twice `memory_limit`. The default stays at 64 MiB. |
| Host memory for a result | 256 times `transfer_limit`, at most 256 MiB. Lifting stops there with an error that names the helper. |
| Native C runtime | It holds the encoded arguments before the provider sees them. Its bound grows with the largest `transfer_limit` of the policy: four times that, plus 768 KiB, which is 1 MiB by default. |
| Unit of data | Unchanged from ADR 0365. Wasmtime counts canonical bytes, including fixed-size values and 8 bytes for each list. Wasmi counts only the contents of text and lists. |

## Measurements

Linux x86-64, 12 logical processors, release `shiki` and optimized helper, on a
machine that also ran other programs.

### `list<f64>` in both directions

| Numbers | Bytes each way | Program | Wasmi | Wasmtime | Session |
| ---: | ---: | --- | ---: | ---: | ---: |
| 10,000 | 80,000 | Interpreter | 0.8 ms (first 1.6) | 1.5 ms (first 8.9) | 1.2 ms (first 2.7) |
| | | Native AOT | 1.6 ms (first 2.7) | 2.7 ms (first 10.4) | 1.6 ms (first 2.9) |
| 30,000 (10,000 atoms) | 240,000 | Interpreter | 1.5 ms (first 4.1) | 3.7 ms (first 13.6) | 4.0 ms (first 8.1) |
| | | Native AOT | 3.8 ms (first 4.8) | 6.1 ms (first 16.0) | 5.2 ms (first 7.2) |
| 1,000,000 | 8,000,000 | Interpreter | 105 ms (first 113) | 202 ms (first 244) | 199 ms (first 242) |
| | | Native AOT | 96 ms (first 97) | 210 ms (first 241) | 287 ms (first 320) |

The guest multiplies each number and returns the list. The time covers encoding,
the call, the guest and decoding, but not the calling program. Six calls ran in
each program. "First" includes compiling the module and, for Wasmtime, starting
the helper. A session does both when it opens. The table has the median of the
other five calls. `memory_limit` was 64 MiB, `fuel` 100 million, and
`transfer_limit` as large as the data. The tests `many_floats_round_trip` and
`a_million_floats_round_trip` in `tests/common/module_limits.rs` repeat this.

### Maximum of `transfer_limit`

The helper received a list and returned it, while the guest memory had grown to
256 MiB. The process may use 512 MiB.

| Data each way | `list<f64>` | Peak RSS | `list<u8>` | `list<record { u8 }>` |
| ---: | ---: | ---: | --- | --- |
| 1 MiB | 77 ms | 94 MB | 154 ms | Trap |
| 2 MiB | 75 ms | 109 MB | 283 ms | The helper ends |
| 4 MiB | 118 ms | 142 MB | Out of memory | The helper ends |
| 8 MiB | 196 ms | 207 MB | Fails | The helper ends |
| 16 MiB | The helper ends | | | |

The host needs far more memory for a list of small elements than the canonical
bytes. 8 MiB is the largest step at which numbers still fit beside the largest
guest memory. Lists of small elements reach the limit of the process first. This
is contained: the call returns `Err`, and the next one starts a new helper.

### Maximum of `module_limit`

Time and peak RSS for checking and compiling in the helper:

| Module | Time | Peak RSS |
| --- | ---: | ---: |
| 15.7 MB, almost only data | 0.05 s | 58 MB |
| 5.4 MB, 300 functions | 1.6 s | 67 MB |
| 16.2 MB, 900 functions | 5.5 s | 165 MB |
| 16.4 MB, 90 functions | 6.6 s | 176 MB |
| 1.1 MB, one function | 0.5 s | 195 MB |
| 1.9 MB, one function | The helper ends | |

A module of 16 MiB compiles within the default `timeout_ms` of 10 seconds on
this machine. As in ADR 0365, the largest function decides the memory, so a
higher maximum would not help such modules.

### Maximum of `memory_limit` and `fuel`

256 MiB is half of what the helper process may use. It leaves room for the
transfer and for compiled components. The maximum of `fuel` is the one of #674.
Only `timeout_ms` bounds time.

## Consequences

* **The GC heap grows in steps.** It starts at 1 MiB and doubles. A
  `memory_limit` below 1 MiB refuses every component that uses Wasm GC, and a
  value between two powers of two has no more effect than the lower one, unless
  a single allocation needs more. The collector uses half of the heap at a time.
* **Sessions keep their memory.** `memory_limit` bounds the whole session, while
  the other limits start again with each call.
* **A call can hold more host memory.** An author who raises `transfer_limit`
  accepts about four times as much for the encoded arguments.

## Alternatives rejected

* **One set of limits for the whole policy.** A small parser and a simulation
  need different ones, and raising the limits for one would weaken the other.
* **No maximum.** The largest lists already end the helper. A policy would
  promise what the process cannot hold.
* **Raising the 512 MiB with `memory_limit`.** The process limit bounds
  hostile compilation, which does not depend on the guest memory.
* **The same default of `module_limit` for both engines.** It would change
  existing policies.
* **A background thread for Wasmi.** It cannot stop Wasmi either.
