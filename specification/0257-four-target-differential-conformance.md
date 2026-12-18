# 0257 — Four-Target Differential Conformance Baseline

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#458](https://github.com/ks250206/shiki-lang/issues/458), [#455](https://github.com/ks250206/shiki-lang/issues/455)

## Context

Epic #455 (Phase 1–5) introduces a shared two-stage Typed IR (`Checked -> HIR -> Core IR`) and migrates the Interpreter VM, Native AOT/JIT, WasmGC, Rust/WASI, and JavaScript backends onto it. Before replacing backend lowering paths, Phase 1a must freeze a black-box differential oracle across all four existing executable targets (`interpreter`, `native`, `wasm`, `js`) so that evaluation order, side effects, exit codes, JSON diagnostic codes, and UTF-8 byte spans cannot drift silently.

Previously, `scripts/conformance.py::check_backends` only compared three targets (`interpreter`, `native`, `wasm`) on the 286-value numeric/Unicode/iterator oracle and two minimal traps (`SHK-R001` and `SHK-R002`). JavaScript (`--target js`) was exercised only by `scalar_text`, and the differential harness did not cover short-circuit evaluation, contracts (`requires`/`ensures`), async `Task` cancellation (`defer`/`errdefer` cleanup ordering), `SHK-R005` call-depth parity, or explicit `main()` execution on built JS ESM library artifacts.

## Decision

1. **Four-target differential baseline (`ALL_TARGETS = ["interpreter", "native", "wasm", "js"]`)**:
   - Extend `scripts/conformance.py::check_backends` to run the 286-value `oracle()` and all differential cases across all four targets via `shiki run <file> --target <target> [--format=json]`.
   - Keep `TARGETS = ["interpreter", "native", "wasm"]` for the specialized numeric suites (`fourier`, `linear_systems`, `gradients`), which depend on `Tensor` FFT/linear-algebra operations not yet implemented on JS.

2. **Explicit JavaScript `main()` execution verification**:
   - `shiki run --target js` uses the explicit CLI runner (`crates/shiki-cli/src/backend/javascript.rs`, 256 MiB Node.js worker) to invoke `main`, forward stdout/stderr synchronously, and map runtime error envelopes into identical `--format=json` diagnostics.
   - In addition, `check_backends` builds ESM modules with `shiki build --target js -o <name>.mjs` and verifies with an explicit Node.js ESM runner that:
     - bare `await import(url)` produces no stdout or stderr (confirming ESM outputs remain side-effect-free libraries), and
     - explicitly calling `await mod.main()` reproduces the exact 286-value oracle stdout (`oracleSha256 == expectedSha256`) and matches effect ordering, error code (`SHK-R001`), and UTF-8 byte span (`0:<startByte>:<endByte>`) on trapping programs.

3. **Differential behavioral and diagnostic matrix**:
   Every case uses UTF-8 BOM (`\ufeff`), CRLF (`\r\n`), and Japanese/multibyte UTF-8 text (including `"式"` and 4-byte emoji `"🍎"`) and compares stdout, exit status, effect ordering, JSON diagnostic schema (`schemaVersion == 1`, `code`, `severity == "error"`, `suggestedFixes == []`, non-empty `message`), exact UTF-8 byte `span` (`file`, `startByte`, `endByte`), and full diagnostic equality (`line`, `column`, `endLine`, `endColumn`, `message`, `span`) against `interpreter`:
   - **BOM, CRLF, and multibyte UTF-8 traps**:
     - `bom-crlf-utf8-r001`: same-line `"式🍎"` before `Int.MAX + 1` (`SHK-R001`), verifying UTF-8 byte offsets independently of character/UTF-16 column counts.
     - `bom-crlf-utf8-r002-div`: `1 / 0` (`SHK-R002`).
     - `bom-crlf-utf8-r002-rem`: `1 % 0` (`SHK-R002`).
   - **Short-circuit evaluation (`&&`, `||`, `??`, `if`/`else`)**:
     - `short-circuit-pass`: verifies left-to-right effect order and confirms unevaluated right-hand branches containing side effects and traps (`1 / 0`, `Int.MAX + 1`) are never executed.
     - `short-circuit-rhs-trap`: verifies LHS effect output before trapping in an evaluated RHS (`SHK-R002`) with exact RHS UTF-8 byte span.
     - `short-circuit-or-rhs-trap` (`false || (1 / 0 == 0)`, `SHK-R002`), `short-circuit-coalesce-rhs-trap` (`none_int ?? (Int.MAX + 1)` with `let none_int: Option[Int] = None`, `SHK-R001`; the span covers the parenthesized operand), and `short-circuit-if-then-trap` (`if true { 1 / 0 } else { 0 }`, `SHK-R002`): every short-circuit form traps in its evaluated operand after the preceding effect, at the exact UTF-8 byte span.
   - **Contract violations (`SHK-R004`)**:
     - `contract-requires`: `requires x > 0` fails before body execution while unwinding caller `errdefer` and `defer` in LIFO order, pointing to the predicate's exact UTF-8 byte span.
     - `contract-ensures`: `ensures result > x` runs body effects and callee `defer` (skipping `errdefer` on normal body return) before failing with `SHK-R004` at the exact postcondition byte span.
   - **Async `Task` cancellation**:
     - `cancellation-timeout-select`: verifies `Task.timeout` (250 ms, so scheduler or GC jitter on a loaded runner cannot expire it before `start:式1` prints) and `Channel`-synchronized `Task.select` cancel losing tasks deterministically, running `errdefer` and `defer` in LIFO order on cancelled tasks and only `defer` on winning tasks.
     - `cancellation-join-trap`: verifies `Channel`-synchronized `Task.join` sibling cancellation when one sibling traps with `1 / 0`, checking argument-ordered effect output (`waiter` then `failer`), LIFO `errdefer`/`defer` cleanup on both tasks, exit status `1`, and `SHK-R002` reporting (not masked by internal cancellation `SHK-R009`) at the exact UTF-8 byte span.
   - **Call depth limit (`SHK-R005`)**:
     - Follows `CALL_DEPTH_LIMIT = 10_000` in `crates/shiki-interpreter/src/lib.rs` (shared by `interpreter`, `native`, WASI `wasm` per ADR 0153, and `js` worker per ADR 0177; `wasm32-unknown-unknown` browser/component targets retain `512` per ADR 0117).
     - `call-depth-below-limit`: prints `"式"` and verifies recursion of depth `9,990` succeeds across all four targets.
     - `call-depth-r005`: verifies unbounded recursion prints its initial `"式深"` side effect and traps with `SHK-R005` at the function identifier's exact UTF-8 byte span across all four targets.

4. **Report schema and local runner ergonomics**:
   - Extend `conformance.json`'s `oracle` object with `targets`, `observedSha256.js`, `trapChecks` (`44` = 11 trap cases × 4 targets), `jsModuleRunner` (`bareImports`, `bareImportSilent`, `mainChecks`, `trapChecks`, all counted from the runs performed), and `differentialChecks` (`passingCases: 3`, `trappingCases: 11`, `totalRuns: 56`), updating `docs/scripts/links.test.mjs` and `docs/src/Conformance.astro` in lockstep. ADR 0262 adds `pipelineAccounting`.
   - The JS module runner writes its own source, embeds the module URL with `json.dumps`, runs Node.js with `--no-warnings`, and parses exactly one diagnostic line.
   - Add `--backends-only` to `scripts/conformance.py` so developers and subsequent Phase 1b/1c PRs can run the 4-target differential suite directly without building pinned v0.9/v1.0 migration baselines.

## Consequences

- All four existing backends (`interpreter`, `native`, `wasm`, `js`) pass every oracle and differential test case byte-for-byte with zero discrepancies.
- CI's conformance and guide jobs enforce 4-target parity on stdout, exit status, effect order, JSON diagnostic codes, and UTF-8 byte spans, providing the fixed regression baseline for Phase 1a (`#459`), Phase 1b (`#460`–`#463`), and Phase 1c (`#464`–`#470`).

## Verification

```sh
cargo build -p shiki-cli --bin shiki
python3 -B scripts/conformance.py --cli target/debug/shiki --backends-only
```
