# 0276 — Core IR Optimization Pass Manager, Constant Folding, and Dead-Code Elimination

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#476](https://github.com/ks250206/shiki-lang/issues/476), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 2b)
- **Builds on:** [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0263](0263-executing-verified-core-ir-on-phase0-vm.md), [ADR 0265](0265-monomorphization-and-trait-dispatch.md), [ADR 0268](0268-core-arrays-strings-and-views.md), [ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md)

## Context

Phase 1b and Phase 1c established the target-independent Core IR schema and `Op::behavior()` classification (ADR 0258), the whole-program structural verifier `ir::verify` and canonical text representation `ir::dump_core` (ADR 0261), Phase 0 VM execution of verified Core IR (ADR 0263), monomorphization and `dyn Trait` dispatch (ADR 0265), guarded ADT pattern-matching decision trees (ADR 0266), closure environments (ADR 0267), owned sequences and zero-copy views (ADR 0268), and block-level `BasicBlock::unwind` cleanup handlers with `Exit::Trap` and `Exit::Resume` (ADR 0269).

Phase 2b of Epic #455 (#476) introduces the Core IR optimization pipeline, starting with constant folding, unreachable basic-block elimination, and dead-value elimination. Two semantic requirements govern every transformation:

1. **No pre-empted or erased failures, and full Phase 1c cleanup preservation.** Constant folding must never evaluate an overflowing or zero-dividing expression at compile time (which would pre-empt an untaken branch's exception), dead-value elimination must never remove unused `MayTrap(Semantic)` instructions (`CheckedAdd`, `CheckedSub`, `CheckedMul`, `CheckedDiv`, `CheckedRem`, `CheckedNeg`, `Index`, `View`, `Update`, pure `Call`) or `Effectful` operations (`Perform`, effectful `Call`), and every pass must preserve `BasicBlock::unwind` cleanup handlers and `core::Function` metadata (`lifted`, bodiless `declaration`, `instance`, `captures`). Unused `Total` instructions and `MayTrap(Resource)` allocations (`Record`, `Variant`, `Array`, `Push`, `Concat`, `Own`, `Environment`, `Closure`, `MakeDyn`) may be eliminated.
2. **Certifiable, toggleable passes wired into the Core pipeline with measurable deltas.** Every pass must support individual disablement via `OptConfig` and `SHIKI_OPT_DISABLE`, run `ir::verify` before and after transformation, preserve dense `BlockId` and `ValueId` numbering, and report before/after metrics across execution time, allocation instruction count, and generated IR size.

## Decision

1. **Pass manager, configuration, and Core pipeline integration (`crates/shiki-interpreter/src/ir/opt/mod.rs`, `ir/run.rs`, `shiki-cli`).**
   - `OptPass` enumerates `ConstFold`, `UnreachableBlocks`, and `DeadValueElim` in canonical pipeline order (`OptPass::ALL`), with stable CLI names `const-fold`, `unreachable-blocks`, and `dead-value-elim`.
   - `OptConfig` provides `OptConfig::default()` (`all()`), `OptConfig::none()`, per-pass `.enable(pass)` / `.disable(pass)` / `.set(pass, enabled)`, comma-separated disable-list parsing (`OptConfig::from_disable_list`), and environment loading from `SHIKI_OPT_DISABLE` (`OptConfig::from_env`). In disable lists, `dce` disables both `unreachable-blocks` and `dead-value-elim`, `all` (or `*`) disables every pass, and `none` (or empty input) leaves all default passes enabled.
   - `optimize_program` runs `ir::verify` before the first pass and delegates to `optimize`, which runs `ir::verify` **immediately after every individual enabled pass**. Unverified input is rejected with `Vec<Violation>` before any pass executes. `IrMetrics` is collected once at pipeline entry and carried forward across unchanged or disabled passes so `dump_core` is recomputed only when a pass mutates the IR.
   - `clone_function`, `compact_function`, and `rebuild_function` preserve all Phase 1c `core::Function` fields (`lifted`, `declaration`, `instance`, `captures`) and every `BasicBlock::unwind` handler link. Bodiless trait method declarations (`declaration.is_some()` with empty `blocks`) are left untouched. When definitions are removed, `compact_function` restores `ir::verify`'s dense `0..num_defs` `ValueId` invariant in deterministic top-to-bottom block-walk order; when definitions are already dense, existing `ValueId`s are preserved verbatim.
   - `ir::prepare_main` (and `ir::prepare_main_with_config`), `shiki run` on the Core interpreter route, and `shiki build --target core-ir` load `OptConfig::from_env()` and optimize verified Core IR before VM compilation or canonical dumping. Invalid `SHIKI_OPT_DISABLE` tokens are rejected deterministically before execution.

2. **Sparse conditional constant propagation and branch simplification (`const_fold.rs`).**
   - `fold_constants` runs monotone Wegman–Zadeck Sparse Conditional Constant Propagation (SCCP) per non-declaration function over the lattice `Top < Const(Literal) < Bottom` and block reachability from entry `BlockId(0)`.
   - Entry parameters start at `Bottom`. Whenever a block becomes reachable and carries `unwind: Some(handler)`, the zero-parameter `handler` block is marked reachable as well so instructions and branches inside cleanup handlers are analyzed and folded. Constants propagate across instructions, single-predecessor `Jump` block parameters, uniform constant arguments across multi-predecessor joins, and `Total` projections (`Field`, `IsVariant`, `Length` on `Array` and `Text`, `ByteLength` on `Text`, and `Capture`) over locally visible definitions. Loop induction variables widen monotonically to `Bottom` across back-edges.
   - Checked integer operations fold **only** when concrete evaluation succeeds without trapping: `CheckedAdd`, `CheckedSub`, and `CheckedMul` via `i64::checked_{add,sub,mul}`; `CheckedDiv` and `CheckedRem` only when `rhs != 0` and `i64::checked_{div,rem}` returns `Some(_)` (preserving `1 / 0`, `1 % 0`, `Int.MIN / -1`, and `Int.MIN % -1`); and `CheckedNeg` via `i64::checked_neg` (preserving `-Int.MIN`). `Compare` folds all six relations on `Int` and `Eq`/`Ne` on `Bool` and `Unit`; `Not` folds on `Bool`. Any trapping or runtime-dependent operation evaluates to `Bottom` and remains in its original basic block with its original `Span`.
   - After fixed-point convergence, reachable non-literal instructions whose converged lattice state is `Const(lit)` matching `inst.result.ty` are rewritten in-place to `Op::Literal(lit)`, and `Exit::Branch` terminators with converged `Const(Literal::Bool(b))` are rewritten in-place to `Exit::Jump` on the selected edge while keeping `Terminator.span`.

3. **Unreachable basic-block and dead-value elimination (`dce.rs`).**
   - `eliminate_unreachable_blocks` computes reachability from `BlockId(0)` with an iterative worklist where a reachable block's successors are its terminator edges **plus** its `BasicBlock::unwind` handler (if any). Unreachable blocks—and any cleanup handlers (along with their `Exit::Resume` blocks) protected exclusively by unreachable blocks—are removed together, surviving `BlockId`s and `BasicBlock::unwind` links are remapped densely (`BlockId(0)` remains `BlockId(0)`), and surviving `ValueId`s are compacted.
   - `eliminate_dead_values` iterates two transformations to a fixed point across all blocks (including cleanup handler blocks) before compacting `ValueId`s:
     - **Backward instruction sweep:** deletes instructions with zero uses across all blocks **if and only if** `is_deletable_when_unused(&inst.op)` holds (`Behavior::Total` or `Behavior::MayTrap(TrapClass::Resource)`), immediately decrementing operand use counts so dead chains collapse in one sweep. Values read inside `unwind` cleanup handlers remain counted as live uses, and `MayTrap(Semantic)` and `Effectful` instructions are never deleted.
     - **Non-entry block-parameter pruning:** drops explicit parameters on blocks `BlockId(i)` (`i > 0`) that have zero uses (or only self-referential loop back-edge uses into the same parameter slot), simultaneously dropping the corresponding argument from every incoming `Edge`. Entry parameters on `BlockId(0)`, zero-parameter cleanup handlers, and implicit `SwitchCase` variant payload parameters are never modified.

4. **Deterministic metrics and differential verification (`metrics.rs`, `tests/ir_opt.rs`).**
   - `IrMetrics` collects deterministic structural counts (`block_count`, `instruction_count`, `block_param_count`, `resource_alloc_ops`, `semantic_trap_ops`, `effectful_ops`, `dump_byte_len`) plus `compile_and_exec_ns` measured via `measure_compile_and_exec` / `compare_timed_execution` on the Phase 0 VM (`0` on `wasm32` where host `Instant::now` is unavailable).
   - `OptReport` records `before`, `after`, `total_delta` (`MetricsDelta`), and per-pass `PassReport` snapshots and timings.

## Consequences

- Untaken constant branches such as `if false { Int.MAX + 1 } else { 10 + 20 }` fold to `30` without pre-empting `SHK-R001`, and untaken branches carrying `defer` / `errdefer` handlers drop both the dead blocks and their orphaned `Exit::Resume` handlers cleanly without violating `ResumeOutsideHandler`.
- Runtime-guarded branches and `defer` / `errdefer` functions preserve cleanup execution order, `Console` output, and exact `SHK-R001` / `SHK-R002` / `SHK-R004` / `SHK-R005` / `SHK-R007` trap diagnostics and spans across all `2^3 = 8` pass enable/disable combinations.
- Unused `Record`, `Variant`, `Array`, `Push`, `Concat`, `Own`, `Environment`, `Closure`, and `MakeDyn` allocations (`MayTrap(Resource)`) are eliminated (`resource_alloc_ops -> 0`), whereas unused `MayTrap(Semantic)` operations (`CheckedAdd/Sub/Mul/Div/Rem/Neg`, `Index`, `View`, `Update`, pure `Call`) and `Effectful` operations (`Perform`, effectful `Call`) are preserved identically.
- All optimization code lives under `crates/shiki-interpreter/src/ir/opt/` without unordered hash iteration or host-only dependencies, compiling cleanly on `wasm32-unknown-unknown`.

## Verification

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --all-targets
cargo check -p shiki-interpreter --target wasm32-unknown-unknown
cargo test -p shiki-interpreter --lib ir::
cargo test -p shiki-interpreter --test ir --test ir_lower --test ir_verify_dump --test ir_vm --test ir_mono --test ir_match --test ir_closure --test ir_seq --test ir_cleanup --test ir_phase1c --test ir_opt --test guide
cargo test -p shiki-cli --test selfhost_ir
cargo test -p shiki-cli --test suite pipeline_fallback
```
