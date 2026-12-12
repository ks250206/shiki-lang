# 0034 — Multi-file tools and allocation measurements

This extends [0010](0010-assist.md), [0012](0012-distribution.md) and [0029](0029-plot.md).

## Inspection and patch previews

Self-contained files retain the schema 1 inspection and single-hole patch protocol. For a linked entry, inspection emits schema 2 with the entry named `.` and imported modules identified by their dotted paths. The CLI reads imports relative to the entry directory. MCP takes an optional `modules` map of complete UTF-8 sources. Both use the usual embedded standard module fallback. MCP never reads host paths.

The `revisions` map binds every reachable source, including unedited dependencies, to its SHA-256 digest over the original bytes. A schema 2 patch must match the map exactly. Each of its `edits` identifies one hole by `file`, zero-based UTF-8 `startByte` and `hole` name. Duplicate, missing and unknown targets fail. Each `replacement` must be one expression in its file's import context. The preview inserts parentheses and edits each file in descending byte order, then links and checks the whole candidate against the same in-memory sources. Only a successful preview returns the changed `sources` and updated `revisions`. Neither API writes files or executes expressions.

## Notebook imports

A caller can provide up to 128 named modules in addition to the embedded `std.plot`. Each update replaces the entire supplied map. Standard names under `std.` are reserved. No filesystem lookup is performed during linking. Only entry functions are cells. All modules and cells pass the usual static checks before evaluation. The existing default-deny policy, deadline, output limit and per-update Console approvals still apply.

A changed module invalidates all its importers transitively. Each cell tracks its import aliases and paths using identifier tokens, conservatively covering type and constructor uses as well as calls. Comments and strings cannot introduce a dependency. Rebinding a used alias invalidates the cell. Recomputed cells invalidate downstream consumers in dependency order. Module and cell snapshots advance together only after a successful update.

## Native CLI profiling

Schema 1 gains `allocations.load`, `allocations.check`, `allocations.run` and `functions[].intervalAllocations`, each with `count` and `bytes`. Counts cover successful requests through the Rust global allocator in the CLI process. Allocation and zeroed allocation count their requested size. Reallocation counts its full new size once. Frees do not reduce totals. These numbers measure allocation traffic. They exclude direct foreign allocations and device memory and do not estimate live or peak usage.

A native CLI wrapper delegates unchanged requests to the system allocator. Its only additional operations inside the allocator are null checks and atomic counters. The interpreter accepts a cumulative sampling callback, so embedding it does not install an allocator. Function intervals accumulate across successful calls and can overlap with child calls and other worker threads. Profiling overhead is included. Summing the function rows can double-count work.

[Assistance tests](../crates/shiki-cli/tests/assist.rs) exercise CLI and MCP previews, transitive changes, failed updates and per-update approval. [Distribution tests](../crates/shiki-cli/tests/distribution.rs) check nested calls, parallel workers, workload sensitivity and failed profiles.
