# ADR 0399 — Unified test plan and isolated native runner

Accepted for #743. This updates the test paths of [ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) and [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md).

## Boundary

Stage 2 resolves the package and expands test declarations in module, declaration and parameter order. The internal `TestPlan` has `schemaVersion: 1`, the failure-cache entry, an indexed source table, hooks and cases. Each case has a zero-based ID assigned before selection, a qualified display name, a file-local snapshot key, the declaration span (file index and UTF-8 byte range), ignore and skip flags, optional timeout in milliseconds, snapshot flag and optional parameter index and literal text. Hooks carry a name, role, declaration span and enclosing group path. The file and group path determine the applicable hooks.

The trusted host reads this version through the existing compiler service channel. It intersects the substring filter with the previous failures, then freezes the selection. Listing exposes source locations and metadata without compiling or starting a child. Ignored cases remain visible. An empty selection produces no executable. Reporters consume case metadata and ordered outcomes, including elapsed time, captured streams, failures, and snapshot results. They do not need the seed checker. The interpreter and JIT adapt their existing test metadata to the shared reports.

## Execution and failure

The selected declarations and their hooks seed a single Core instance queue. A generated entry reads one case ID via `Cli.args` and invokes its hooks and body. The host verifies the complete program before native emission. One link serves all selected cases. Each child runs one case, so a trap, nonzero exit or timeout leaves later cases runnable. Results are collected in plan order. A successful snapshot branch appends the returned UTF-8 string and a NUL-delimited decimal byte count to stdout. Reading from the end separates it from guest output, including embedded NULs.

Preparation can retry lowering with the full prelude before linking. Once a case has started, no child result, diagnostic, cache or report error can request a suite handoff or retry. This preserves ADR 0310 even when guest output resembles a compiler diagnostic.

The wall-clock deadline includes hooks. The case attribute overrides the CLI setting, which defaults to 10,000 ms. Capture uses temporary files to avoid full pipes and waits on the direct child. Windows creates it suspended, assigns it to a kill-on-close Job Object and resumes its main thread. Unix starts a dedicated process group. Timeout and guard destruction terminate the tree and reap the child. Forced termination cannot guarantee guest cleanup.

## Compatibility

The final JSON line retains the version 1 summary with per-case result events in `tests`. Failures precede it as diagnostic lines. JUnit groups by source and preserves both streams. Snapshot and failed-test files retain ADR 0087 formats. Complete updates prune removed keys, while selective updates retain them. The native dispatcher lacks line probes. Stage 2 rejects coverage requests with `SHK-B001` before execution. The existing interpreter coverage command remains available for compatible programs.

The runner uses the Stage 2 language subset. A `linear struct` currently receives the existing affine move checks. Exact consumption remains outside this change. Const-generic declarations and calls can participate in a plan. A bare const parameter in a value expression and native lowering of `Vector` still depend on compiler support. A diagnostic during checking or lowering stops execution before any case starts.

No runtime, slot, provider or host ABI changes are required.
