# 0263 — Executing Verified Core IR on the Phase 0 VM

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#463](https://github.com/ks250206/shiki-lang/issues/463), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 1b)
- **Builds on:** [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0260](0260-checked-to-hir-and-core-basic-lowering.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0262](0262-pipeline-route-accounting-and-fallback-detection.md), #225 (Phase 0 register VM)

## Context

ADR 0260 lowers the basic subset (Unit, Int, Bool, immutable `let`, `if`, direct calls, `return`, checked `+`) to Core IR. ADR 0261 verifies it and dumps it canonically. ADR 0262 records which route actually ran. Nothing executes Core IR yet. Phase 1b of #455 asks for three things. Core must run on the existing Phase 0 VM, without a second general-purpose VM. Anything the VM cannot run must be rejected before any side effect. A branch that is not taken must never trap, and a taken one must report `SHK-R001` at the original expression, exactly as the evaluator does.

## Decision

1. **Only verified IR is compiled.** `ir::compile(&Verified<'_>) -> Result<Executable, Unsupported>` is the only entry point. It never takes a raw `Program<core::Function>`. `ir::prepare_main(&Checked)` lowers (ADR 0260), verifies (ADR 0261) and compiles the whole program, then finds a parameterless `main`. Any failure comes back as `Unsupported { span, feature }`, before anything has run. A verifier violation is reported as `unverified Core IR` at the first violation's span.

2. **Phase 0 VM instructions, not a new interpreter.** `eval/numeric/core_ir.rs` is a child module of the Phase 0 register VM (`eval/numeric.rs`, #225). It emits the VM's existing `Op`s, and the VM's own `execute_ops_from` loop runs them:
   - Every SSA value gets the word register with its own index. `Unit` is 0, `Bool` is 0/1, and `Int` holds its bits.
   - `Literal` emits no code. SSA constants go into the frame's initial register image.
   - `CheckedAdd` becomes `Op::AddI64(dst, a, b, span)`, with the span of the Core instruction (the source `a + b`). The trap is the VM's own `SHK-R001`.
   - `Exit::Jump` becomes parallel copies of the block arguments plus `Op::Jump`. The copies go through temporaries when a destination parameter is also a source. `Exit::Branch` becomes `Op::Branch` to the else edge, falling through into the then edge. `Exit::Return` becomes `Op::Return(reg)`.
   - A `Callee::Direct` call with a closed, empty effect row becomes `Op::CallSelf(site, span)` through this module's call-site table. `CallSelf` already suspends the loop for the `FnTemplate` self-call stack. Its doc now covers both users.
   - The executor keeps frames on an explicit, pooled stack. Each frame is a fresh copy of the callee's image. Recursion therefore uses neither the Rust stack nor any shared state. Entering a frame while `CALL_DEPTH_LIMIT` frames are active traps with `SHK-R005` at the callee's name, as `Vm::invoke_body` does. Backtraces are built the way `Vm::attach_backtrace` builds them. Calls poll for cancellation every 256 calls, and backward jumps poll through the loop's existing tick.

   Everything else is rejected at compile time, and its span is reported: `Switch`, `Trap`, `Unreachable`, `CheckedDiv`, `Perform`, `Record`/`Field`, `Variant`/`IsVariant`, arrays and views, `Environment`/`Capture`/`Closure`, `Callee::Closure`/`Callee::Dyn`, non-empty effect rows on signatures or calls, functions without a body, and any type other than Unit/Int/Bool.

3. **Re-execution is idempotent.** An `Executable` owns only code and images. Every call builds new frames, so a second run, including one after a trap deep in recursion, returns the same value or the same diagnostic and backtrace.

4. **CLI.** `shiki run --target interpreter` (also the default target) is the first wired route (`pipeline::core_support`):
   - `--pipeline core` and `--pipeline auto` call `pipeline::interpreter` after type checking and before anything runs. If `prepare_main` succeeds, the route `core` is recorded before execution, so a run that traps (`SHK-R001`, `SHK-R005`) is still `core`. The program then runs on the Phase 0 VM and only there. The evaluator is never entered afterwards, so `auto` cannot run the program twice. `main`'s value is discarded, as the evaluator discards it.
   - If `prepare_main` fails, `core` records `unsupported` with the reason `core_unsupported` and exits 1 with `SHK-B001`, at the unsupported construct, naming the feature. `auto` falls back to the evaluator, which has not started yet, and records `legacy_fallback` with the reason `core_unsupported`.
   - `--pipeline legacy` and the ADR 0262 hook `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` skip the attempt and run the evaluator as before.
   - With `--policy`, the program counts as unsupported. A policy only grants effects, which the subset has none of, and the evaluator keeps validating policy files.
   - Native, WASM and JavaScript stay unwired (`core_pipeline_not_wired`).

   `shiki build <file> --target core-ir [-o FILE]` writes `ir::dump_core` of the lowered and verified program to the file or to stdout, without running anything. A program outside the subset, or one that fails verification, exits 1 with `SHK-B001`. `--pipeline legacy` is refused for this target. This change does not touch `reference/cli.md`, which is being edited in parallel (#493). The `shiki --help` synopsis lists the target.

5. **Conformance.** `CORE_CONFORMANCE_CASES` registers two interpreter cases. Each one is run strictly with `--pipeline core` (ADR 0262), then with `auto`, which must take route `core` (counted as `autoCore`), and with `legacy`. All three must match byte for byte, stderr diagnostics included. The cases' `build --target core-ir` dumps must be identical on two runs. Each dump is saved as `<failure-artifacts>/<case>.core`, and its SHA-256 is reported as `coreCases[].coreIrSha256`.
   - `phase1b-branch-guarded-add`: `choose(false, Int.MAX, 1)`, shadowed locals and a self-recursive direct call. It succeeds.
   - `phase1b-branch-selected-overflow`: `choose(true, Int.MAX, 1)` in a source with a BOM, CRLF line endings and a Japanese comment. It fails with `SHK-R001` at the exact UTF-8 byte span of `a + b`.

   `CORE_UNSUPPORTED_PROBE` (closure, `format`, `Console`) still records `unsupported` on all four targets. `docs/scripts/links.test.mjs` checks the per-target counts: `coreSucceeded` and `autoCore` equal the registered runs, and `legacySucceeded` is 1 plus the registered runs.

## Consequences

- The interpreter now reports real Core progress: `coreSucceeded > 0`. Ordinary programs that print still fall back on `auto` with the reason `core_unsupported`, because `Console` is outside the subset. Their output is unchanged.
- The VM has no comparison or subtraction instructions on the Core path, because ADR 0260 lowers neither. Recursion in this phase therefore ends on a `Bool` argument or by trapping. Tests use `twice(true, 21)`, `ping`/`pong` and `climb(Int.MAX + -3)` rather than `fib(15)`. Widening the subset later only adds cases to `compile_fn`. The executor and the CLI routing stay as they are.
- `auto` records route `core` with `requestedPipeline: "auto"`, which ADR 0262 counts as `autoCore`. No new route name was introduced.

## Verification

```sh
cargo test -p shiki-interpreter --test ir_vm --test ir_lower --test ir_verify_dump
cargo build -p shiki-cli --bin shiki
cargo test -p shiki-cli --test suite pipeline_fallback
python3 -B scripts/test_conformance_fallback.py
python3 -B scripts/conformance.py --cli target/debug/shiki --backends-only
# Reproduce a case by hand:
SHIKI_PIPELINE_TRACE=trace.jsonl target/debug/shiki run case.shiki --pipeline core --format=json
target/debug/shiki build case.shiki --target core-ir
```

`tests/ir_vm.rs` compares the Core path with the evaluator on return values (Int, Bool, Unit), shadowing, left-to-right argument traps (`pair(Int.MAX + 1, Int.MAX + 2)` traps at the first argument), self and mutual recursion, early `return`, `SHK-R001` and `SHK-R005`. For traps it compares the full diagnostic, including the backtrace. It also covers re-execution, rejection of a verified program containing `CheckedDiv` before anything runs, and parallel copies of block arguments on a hand-built loop. Every positive test in `tests/ir_lower.rs` now also verifies and compiles its output.
