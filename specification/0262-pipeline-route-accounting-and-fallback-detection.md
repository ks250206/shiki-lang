# 0262 — Pipeline Route Accounting and Fallback Detection

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#459](https://github.com/ks250206/shiki-lang/issues/459), [#455](https://github.com/ks250206/shiki-lang/issues/455)
- **Builds on:** [ADR 0257](0257-four-target-differential-conformance.md)

## Context

Epic #455 moves the Interpreter VM, Native, WASM and JavaScript backends onto a shared Core IR, one target and one language subset at a time (#463 interpreter; #469, #470, #473, #482 for the others). During that migration the existing backends stay in place. If dispatch silently sends a program that should take the new path to an old backend, the ADR 0257 differential suite still passes: the old backend produces the right bytes. The migration's progress would then be overstated. #455 requires that unsupported features are never counted as successes, and #459 requires CI to catch a fallback and keep the minimal input.

## Decision

1. **Pipeline selection.** `shiki run` and `shiki build` take `--pipeline auto|core|legacy`, or `SHIKI_PIPELINE` with the flag taking precedence. Other commands reject the flag and ignore the variable. An unknown value is a usage error (exit 2).
   - `legacy` runs the existing evaluator or code generator.
   - `auto` (default) uses the Core path when it is wired for the target, otherwise the legacy backend.
   - `core` is strict. After type checking and before any program side effect, an unwired target exits with `SHK-B001` (`--pipeline core does not support the <target> target yet (<reason>)`) and never falls back. A build writes no output.
   No target is wired yet, so `core` refuses all four targets with the reason `core_pipeline_not_wired`. `crates/shiki-cli/src/pipeline.rs::core_support` is the one place a later PR declares a target wired.

2. **Route recorded where the code ran.** With `SHIKI_PIPELINE_TRACE=<path>`, the CLI appends one JSON line per process:
   `{"schemaVersion":1,"command":"run","target":"js","requestedPipeline":"auto","actualRoute":"legacy_fallback","reason":"core_pipeline_not_wired"}`.
   `actualRoute` is `core`, `legacy`, `legacy_fallback` or `unsupported`. The legacy routes are recorded by `pipeline::enter_legacy`, which runs at the entry of each legacy branch: the interpreter evaluator in `execute`, `backend::compile` (native, WASI, MIR), `backend::javascript::compile`, `interop::build` and the GPU runner. A `--pipeline core` run that reaches one of them, through a dispatch bug or the test hook below, is therefore recorded as `legacy_fallback`, never as `core`. Nothing is written to stdout or stderr, so ordinary output and `--format=json` diagnostics are unchanged. A trace that cannot be written is skipped. The harness requires the line, so a missing line fails there.

3. **Test-only hook.** `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` makes the `core` guard let the run through to the legacy backend, as a dispatch bug would. The run produces correct output, and the trace records `legacy_fallback` with the reason `forced_legacy_fallback`. The harness strips the variable from every run except the self-test.

4. **Per-target accounting in `scripts/conformance.py`.** Every differential run in `check_backends` goes through `run_accounted`. It reads the trace, checks that the route is allowed for the requested pipeline (`auto`: `core` or `legacy_fallback`; `legacy`: `legacy` only), and counts the run in `oracle.pipelineAccounting.targets.<target>`:
   - `coreSucceeded`: registered Core cases that ran on `core` under `--pipeline core` and matched their expected stdout, status, diagnostic code and UTF-8 span. `unsupported` and `legacy_fallback` never count here. `totals.coreSucceeded` must equal the number of registered runs.
   - `autoCore`: `auto` runs that took the Core path.
   - `unsupported`: the per-target `CORE_UNSUPPORTED_PROBE`, which must exit 1 with `SHK-B001`, print nothing (its `"式probe"` effect must not run), and record `unsupported` with a reason.
   - `legacySucceeded`: the oracle run once per target under `--pipeline legacy`.
   - `legacyFallback`: every other oracle, differential and JS-module build run under `auto`.
   The ledger checks that the buckets sum to `runs` for each target. `reasons` breaks the reasons down by bucket.

5. **Core case registry and hard failure.** `CORE_CONFORMANCE_CASES` is a list of `CoreCase(name, text, stdout, targets, status, code, needle)`. It is empty until #463. `verify_core_case` runs each registered target with `--pipeline core`. A route other than `core`, a missing trace, or any output mismatch is a hard failure (`CoreRouteFailure`), and it writes the case's source verbatim to `<failure-artifacts>/<name>.<target>.shiki`, plus a `.json` with the problems, route record, output and a reproduction command. Registered cases must stay minimal, since a failing case is saved as its own reproduction. `--failure-artifacts` defaults to `target/conformance/fallback-repro`, and CI uploads it on failure.

6. **Negative tests.** The completion criterion is: *意図的に旧経路を通すと新経路指定のテストが失敗し、最小入力が残る。* Three checks cover it:
   - `fallback_detection_self_test`, inside every `check_backends` run, forces a Phase 1b-shaped case (`if`, checked `+`, direct call) onto the legacy backend on all four targets. Each run must raise `CoreRouteFailure` with `fallback detected` and leave a non-empty reproduction identical to the input. The result is reported as `pipelineAccounting.fallbackDetection`.
   - `scripts/test_conformance_fallback.py` (unittest) asserts the same, plus three more behaviours: an unwired Core case fails as `unsupported` and is not counted as a success; the unsupported probe is clean on every target; `auto` and `legacy` are counted. CI runs it on every PR before the conformance step.
   - `crates/shiki-cli/tests/pipeline_fallback.rs` (in the `suite` test binary) checks the CLI contract directly: the routes recorded for `auto`, `legacy` and `core`; refusal before side effects on all four targets and on `build`; the forced hook; flag-over-environment precedence; usage errors; and no side channel without a trace path.

## Consequences

- A backend PR in Phase 1b or 1c registers its cases in `CORE_CONFORMANCE_CASES`, marks its target wired in `core_support`, and reports a non-zero `coreSucceeded` only for programs that really ran on the Core path.
- Once a target is wired for every language feature the probe uses, `CORE_UNSUPPORTED_PROBE` has to change to a program with a still-unsupported feature.
- `docs/scripts/links.test.mjs` and `docs/src/Conformance.astro` read `pipelineAccounting`. The reference pages `reference/targets.mdx` (ja/en) document the flag, the trace and the accounting.

## Verification

```sh
cargo build -p shiki-cli --bin shiki
python3 -B scripts/conformance.py --cli target/debug/shiki --backends-only
python3 -B scripts/test_conformance_fallback.py --cli target/debug/shiki
cargo test -p shiki-cli --test suite pipeline_fallback
```
