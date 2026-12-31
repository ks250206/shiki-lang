---
title: Profile interpreter execution
description: Find hot functions and loops, distinguish packed execution from tree walking, and read heap allocation intervals.
---

Create `count.shiki` with two loops in the same function.

```shiki
fn main() effects { Console } {
  let mut n = 0
  for y in 0..<20 {
    for x in 0..<100 { n += x + y }
  }
  println(n)
}
```

```sh
shiki profile count.shiki
shiki profile count.shiki --loops
shiki profile count.shiki --loops --format=json > loops.json
```

Plain `profile` emits the existing version 1 JSON with no loop probes. It runs the program under the selected policy, discards its stdout and records `stdoutBytes`. External effects still occur. Compare `loadNs`, `checkNs` and `runNs` to separate loading, static checks and execution. Each `functions` row identifies a declaration by `file` and `startByte`, counts successful `calls` and sums elapsed `inclusiveNs` across those calls. A packed loop inlines the functions it calls: they are counted, but their time and allocations belong to the loop and the function around it. `inlinedCalls` appears when some of the `calls` ran that way; `inclusiveNs` covers the others.

## Read a loop report

`--loops` prints a table. Add `--format json` or `--format=json` to extend the function report with `loops` and the measurement notes in `loopProfile`. The outer loop above has one entry and 20 iterations. The inner loop has 20 entries and 2,000 iterations.

| Field | Meaning |
| --- | --- |
| `function`, `kind`, `file` | Enclosing function, `for` or `while` (including unconditional `loop`), and source file |
| `startByte`, `endByte` | Zero-based byte offsets with an exclusive end. `line`, `column`, `endLine` and `endColumn` are one-based, with columns counted in Unicode scalar values. |
| `id`, `parentId`, `depth` | The parent is the closest active loop on this evaluator, including across calls. Roots have a null parent and depth zero. Worker evaluators have independent stacks. Different parents or routes produce separate rows unless recursion re-enters an active site. |
| `entries`, `iterations` | Times the loop was entered and total body starts. An empty range counts as one entry and zero iterations. A body that breaks or returns counts once. |
| `inclusiveNs`, `selfNs` | Total elapsed wall time executing the loop, and the sum of each activation’s wall time minus the time in its direct child loops. Packed compilation and register setup occur outside that packed interval. |
| `route`, `routeChangedByProfiling` | `packed` runs numeric register instructions. `tree_walk` evaluates expressions individually. A loop takes the route of an evaluator run without profiling, also when it calls helper functions. The flag is true, and the table shows `tree_walk*`, only where that run would compile the whole surrounding function: a profile walks its body to time it, so a loop with a recursive call, for example, is packed only in a run. Each function is judged by its first call. Ordinary `run --target interpreter` can also select the Core VM for the whole program. |

A `while let` iteration starts only when the full condition succeeds. A generator loop pauses at each `yield` and resumes when the caller requests another item or closes the iterator. Resuming adds no entry. The consumer’s own work stays outside the generator’s time and allocation intervals.

When recursion re-enters an active site on the same route, it reuses that row. All activations contribute entries, iterations and self time. Only the outermost activation contributes inclusive time and allocations. Recursive edges are omitted from the displayed tree, so summing visible child rows alone cannot reconstruct self time in recursive programs.

Compare `selfNs` to find hot loops without counting nested work twice. Short loops entered many times are especially sensitive to timing overhead. Repeat ordinary `shiki run --target interpreter` on the same input to confirm improvements.

## Interpret heap requests

`allocations.load`, `allocations.check` and `allocations.run` cover each phase. Function and loop `intervalAllocations` use the same process-wide Rust heap counters. `count` counts successful requests and `bytes` sums requested sizes, including the new size on reallocation. Frees do not reduce either counter. Intervals include child loops, concurrent tasks and measurement work, so they can overlap. Loop rows exclude growth of the local recorder’s tables and stack. These figures do not measure peak memory or GPU allocations.
