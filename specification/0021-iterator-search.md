# ADR 0021 — Short-circuit iteration and fallible reduction

Extend the existing reusable pipeline. Each traversal copies its stage state. A stage observes only the values emitted by the preceding stage. Counts are nonnegative Int values on all targets, including Wasm. A negative count fails at method invocation with SHK-R007.

- `skip(n)` discards the first n items. `skip_while(p)` stops testing after the first false result and emits that item. `take_while(p)` ends traversal on the first false result and excludes that item. `filter_map` emits the payload of each Some.
- `first`, `find`, `find_map` and `position` stop on the first acceptable value. The position is zero-based in the transformed sequence. `any` stops at true and `all` at false. The empty results are false and true respectively.
- `last`, `count` and `reduce` consume all outputs. Count and position use checked Int counters. Reduction associates left and starts at the first element. Empty input gives None for searches, first, last and reduce.
- `try_fold(initial, step)` threads the payload of each Ok into the next step. The first Err is returned unchanged and ends traversal. Empty input returns Ok(initial). The accumulator, input and error types are independent. Traps still propagate as diagnostics.

All callbacks are pure. No intermediate array is required. No method changes the source. The interpreter and the two compiled targets use the same traversal implementation. The black-box suite checks the results against Python, including empty inputs.
