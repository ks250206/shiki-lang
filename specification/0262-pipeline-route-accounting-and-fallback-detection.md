# 0262 — Pipeline Route Accounting and Fallback Detection

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#459](https://github.com/ks250206/shiki-lang/issues/459), [#455](https://github.com/ks250206/shiki-lang/issues/455)
- **Amended:** 2026-12-22 for the Stage 2 Wasm routes, [#635](https://github.com/ks250206/shiki-lang/issues/635). Decisions 1 and 2 describe the current behaviour. Decision 7 is new.
- **Builds on:** [ADR 0257](0257-four-target-differential-conformance.md)

## Context

Epic #455 moves the Interpreter VM, Native, WASM and JavaScript backends onto a shared Core IR, one target and one language subset at a time (#463 interpreter; #469, #470, #473, #482 for the others). During that migration the existing backends stay in place. If dispatch silently sends a program that should take the new path to an old backend, the ADR 0257 differential suite still passes: the old backend produces the right bytes. The migration's progress would then be overstated. #455 requires that unsupported features are never counted as successes, and #459 requires CI to catch a fallback and keep the minimal input.

## Decision

1. **Pipeline selection.** `shiki run` and `shiki build` take `--pipeline auto|core|legacy`, or `SHIKI_PIPELINE` with the flag taking precedence. Other commands reject the flag and ignore the variable. An unknown value is a usage error (exit 2).
   - `legacy` runs the existing evaluator or code generator.
   - `auto` (default) uses the Core path when it is wired for the target, otherwise the legacy backend.
   - `core` is strict. After type checking and before any program side effect, an unwired target exits with `SHK-B001` (`--pipeline core does not support the <target> target yet (<reason>)`) and never falls back. A build writes no output.
   When this ADR was accepted no target was wired. `crates/shiki-cli/src/pipeline.rs::core_support` is the one place that declares a target wired. Today it covers `run` on the interpreter and the JIT, and `run` and `build` on native, both WASI previews, WasmGC and JavaScript, with typed libraries. Only non-JavaScript bindings and MIR still refuse with `core_pipeline_not_wired`.

   The pipeline does not otherwise select the frontend. A compiler with Stage 2 gives `auto` and `core` to the same Stage 2 driver, and only `legacy` goes to the host. The flag and the variable behave the same, and an unknown value is refused before either frontend starts. `core` differs from `auto` in one way: where `auto` would switch to a legacy implementation, `core` refuses.

2. **Route recorded where the code ran.** With `SHIKI_PIPELINE_TRACE=<path>`, the CLI appends one JSON line per process that selects a route. The variable only observes: setting it changes neither the frontend nor the artifact, the output or the diagnostics. The original fields are:
   `{"schemaVersion":1,"command":"run","target":"js","requestedPipeline":"auto","actualRoute":"legacy_fallback","reason":"core_pipeline_not_wired"}`.
   `actualRoute` is `core`, `legacy`, `legacy_fallback` or `unsupported`. The legacy routes are recorded by `pipeline::enter_legacy`, which runs at the entry of each legacy branch: the interpreter evaluator in `execute`, `backend::compile` (native, WASI, MIR), `backend::javascript::compile`, `interop::build` and the GPU runner. A `--pipeline core` run that reaches one of them, through a dispatch bug or the test hook below, is therefore recorded as `legacy_fallback`, never as `core`. Nothing is written to stdout or stderr, so ordinary output and `--format=json` diagnostics are unchanged. A trace that cannot be written is skipped. The harness requires the line, so a missing line fails there.

   A run is recorded before user code starts, so a trap keeps its route. A build is recorded when its output is published, or at exit if the decided route published nothing. Usage errors, checker errors and I/O failures before a decision leave no line.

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

7. **Events before the final route.** A build can pass through Stage 2, its validator, the host compiler and the bundler. One route name cannot say why it ended where it did. Every record except a native one therefore has these additional fields:

   | Field | Meaning |
   | :--- | :--- |
   | `frontend` | `stage2` if Stage 2 received the build or run, even if it later handed it over. `stage0` if the host compiled it from the start. |
   | `stage2` | The Stage 2 compiler available to the process: `embedded`, `external` (`SHIKI_STAGE2_BIN` or a standalone driver), or `absent`. `absent` marks a development build, whose results must not be counted as Stage 2 results. |
   | `feature`, `span`, `line`, `column` | The first rejection, as in a native record. They stay when a later step succeeds. A rejection without a source position has only `feature`. |
   | `events` | The events below, in the order they happened. |

   Each event has `event` and `by` (`stage2` or `host`). Rejections also have `code`, `feature` and, if known, a position.

   | Event | Recorded when |
   | :--- | :--- |
   | `stage2_rejected` | Stage 2 gives the program up. `phase` is `requirement` (a declaration owned by the host, such as a generator), `check`, `generate`, `link`, or `unknown` for an older compiler that gives no reason. |
   | `large_function` | One function has more than 50,000 expressions, so `auto` bundles without trying direct generation. The position is the function's name. The embedded router applies this rule in place of Stage 2, and the host applies it again, but it is recorded once. |
   | `validator_rejected` | A generated Preview 1 module fails validation before it is linked or published. |
   | `handoff` | Stage 2 passes the program to the host compiler. This is not a fallback: the host may still generate direct output. |
   | `host_rejected` | The host's own attempt fails. `phase` is `generate`, `link` when the generated module needs something the target lacks, such as a network on Preview 1, or `bundle` when the program was sent to the bundled runner and that cannot run it either. |
   | `provider_linked` | The provider reactor is linked into the module. |
   | `adapter_attached` | The Preview 2 adapter turns the module into a component. `world` is `command` or `proxy`. |
   | `fallback` | A legacy implementation takes over. `to` is `bundled_runner`, `legacy_backend` or `evaluator`. `permittedBy` is `auto`, `test_hook` for decision 3, or `null` for a dispatch bug. An explicit `legacy` request is not a fallback. |
   | `output` | A build published its file. `artifact` is `direct` or `bundled_runner`, and `bytes` is its size. For WebGPU on `wasm-gc` that is the module, not its JavaScript host. A run has no such event, nor has a `gpu` build, which is linked after its route is recorded. |

   `actualRoute` stays the final route. For example, `core` with `validator_rejected`, `handoff` and an `output` by `host` means that the host generated a valid direct module after Stage 2 produced an invalid one.

   A build is recorded when it ends. A run is recorded when its route is decided, before user code can start, so an endless or interrupted run also has its record.

   Stage 2 sends its reason through the virtual file service before it asks for the handoff, and the host keeps it. A separate Stage 2 process writes its events beside the handoff marker. If that file is missing or damaged, the build goes on and the record has an `unknown` rejection. A standalone one without a parent records `unsupported` itself. The compiler and runtime ABI versions do not change.

   `gpu` builds, `wit`, `component`, `browser`, `wasip2` and WebGPU have no legacy generator. `legacy` is refused there with the reason `legacy_pipeline_unsupported`, before any output. An unknown pipeline is a usage error (exit 2) before the program is read, also for `test --target jit` and in the standalone driver. That driver records the same `legacy` refusals. It has neither an evaluator nor a runner, so `legacy` for its other targets, except a native build, is a usage error.

   Native records are unchanged. They already carry the first rejection (ADR 0333), and neither `stage2` nor `events` is added to them.

   `--explain`, `--release` and `--bindings` still select the host for Wasm targets, as before. [#653](https://github.com/ks250206/shiki-lang/issues/653) decides whether `auto` may bundle at all.

## Consequences

- A backend PR in Phase 1b or 1c registers its cases in `CORE_CONFORMANCE_CASES`, marks its target wired in `core_support`, and reports a non-zero `coreSucceeded` only for programs that really ran on the Core path.
- Once a target is wired for every language feature the probe uses, `CORE_UNSUPPORTED_PROBE` has to change to a program with a still-unsupported feature. Since #635 it is a generator: `core` on `wasm` now accepts what the direct emitter accepts, which includes the closure and `format` of the first probe.
- `docs/scripts/links.test.mjs` and `docs/src/Conformance.astro` read `pipelineAccounting`. The reference pages `reference/targets.mdx` (ja/en) document the flag, the trace and the accounting.
- Before #635, a trace or `--pipeline` sent every build except native to the host. `examples/dataframe.shiki` was then measured as a bundled interpreter of about 22 MB, although Stage 2 generates a module of about 0.3 MB. Wasm figures from traces taken before this amendment have to be measured again.
- `crates/shiki-cli/tests/selfhost_routes.rs` compares builds with and without a trace, under `auto` and `core`, and with the cache on and off. It also forces a handoff, a validator rejection and the large-function shortcut.

## Verification

```sh
cargo build -p shiki-cli --bin shiki
python3 -B scripts/conformance.py --cli target/debug/shiki --backends-only
python3 -B scripts/test_conformance_fallback.py --cli target/debug/shiki
cargo test -p shiki-cli --test suite pipeline_fallback
python3 scripts/selfhost_bootstrap.py --release --keep-stage2 target/stage2 --keep-stage2-standalone target/standalone
SHIKI_TEST_STAGE2=target/standalone/stage2 cargo test --release -p shiki-cli --test selfhost_routes
SHIKI_STAGE2_DIR=target/stage2 SHIKI_PROVIDERS_DIR=target cargo test --release -p shiki-cli --test selfhost_routes
```
