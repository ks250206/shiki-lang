# 0266 — ADTs and Guarded `match` as Core Decision Trees

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#465](https://github.com/ks250206/shiki-lang/issues/465), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 1c)
- **Builds on:** [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0260](0260-checked-to-hir-and-core-basic-lowering.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0263](0263-executing-verified-core-ir-on-phase0-vm.md), ADR 0236 (value registers), ADR 0253/0254 (implicit dot, `is`)

## Context

After ADR 0263 the Core path runs only Unit, Int and Bool with `+`, `if`, `let`, `return` and direct calls. Phase 1c of #455 starts with data: structs, enums, tuples, `Option` and `Result`, and the `match` that takes them apart. The evaluator (`Vm::match_expr`) evaluates the scrutinee once and then tries the arms top to bottom; an arm's guard runs only after its pattern matched and bound its names, and a false guard moves on to the next arm. Core has to preserve exactly that, including which guard traps and where, while giving later phases (#464 monomorphization, #466 closures) an explicit control-flow graph rather than a tree walker.

## Decision

1. **ADT declarations on first use.** HIR lowering declares an ADT the first time a type needs it, so a program without data keeps `adts` empty and its dump unchanged. User structs and enums keep their generic parameters (`IrTy::Param`); a struct-like variant's hidden payload struct `Enum@Variant` (ADR 0120) is an ordinary record. `Option[T]` (`None`, `Some`), `Result[T, E]` (`Ok`, `Err`) and each tuple arity (`@tuple`, fields `.0`…) are generic builtins with synthetic spans. Core types are closed instances such as `a2[Int]`. Field and payload types come from the checker's declarations; variants resolve by tag against the scrutinee's or the expression's type, so `Some`, `Shape.Dot`, `.Dot` (the checker's #447 rewrite) and scoped `Enum@Dot` all name the same `VariantId`.

2. **Expressions.** Struct literals evaluate their fields in source order and emit one `Op::Record`; a struct-like variant is `Op::Variant` around the payload record. `Op::Field` reads struct and tuple fields; constructors emit `Op::Variant`. Scalar operators join `CheckedAdd`: `CheckedSub`, `CheckedMul`, `CheckedDiv`, `CheckedRem` and `CheckedNeg` (`-x`) trap with `SHK-R001`/`SHK-R002` at the source operator's span; `Compare` (`eq`, `ne` on two scalars of one type, `lt`/`le`/`gt`/`ge` on Int) and `Not` are total. `&&` and `||` lower to a branch whose deciding edge passes the left operand itself to the join, so the right operand runs only when needed. The dump spells the new operations `checked_sub`, `checked_mul`, `checked_rem`, `checked_neg`, `eq`…`ge` and `not`; the `shiki-core v1` header is unchanged because no existing line changes.

3. **`match` as a decision tree** (`ir/pattern.rs`). The scrutinee is lowered once, in the current block. The arms become a matrix with one row per arm in source order and one column per value in hand:
   - A binding records the column's value for its row; `_` and `()` match anything.
   - If the first row has only wildcards left, it is the arm the evaluator would choose. Without a guard it jumps to the arm's body. With one, the guard is lowered there, with the row's bindings in scope, and its `Exit::Branch` goes to the body when true and to the **remaining rows on the same columns** when false. Nothing is re-evaluated or re-tested on that edge.
   - Otherwise the first column where the first row tests something is split: an enum by one `Exit::Switch` whose case blocks take the variant's payload as **block parameters** (no payload operation exists; the rows naming no variant share the `default` edge, absent when every variant is named); a Bool by `Exit::Branch` on the value; an Int literal by `Compare(Eq)` with the literal and a branch whose false side keeps every row that does not name that literal; a struct or tuple is never tested, only taken apart by `Op::Field` for the fields some row tests or binds.
   - Each arm body is one block whose parameters are the arm's bindings in source order, so a body reached from several leaves is lowered once. An empty matrix is `Exit::Unreachable`; the checker's exhaustiveness check (`SHK-M001`) makes it dead.
   Rows keep source order in every branch, so guards run in source order, each only after its own pattern matched and every earlier candidate on that path was rejected. A trapping guard reports its own span; a guard below an arm that was chosen never runs.

4. **Desugared forms reuse the tree.** `e is P` and `let P = e else { … }` are already `match`es after parsing (`is`: an implicit `_ => false` arm; let-else: the rest of the block as the first arm). An irrefutable `let (a, b) = …` or `let P { x, .. } = …` destructures with `Op::Field` directly.

5. **The Phase 0 VM runs it** (`eval/numeric/core_ir.rs`). An ADT value lives in the value register with its SSA index as the evaluator's `Value`: a struct is `Value::Record` (fields by sorted name, as `record_from` requires), a variant or tuple is a tagged value. `Record`/`Variant` emit the existing `Op::Make`, `Field` emits `Op::Field`, a switch emits `Op::TagIs` and `Op::Branch` per case (the last case of an exhaustive switch is untested) and `Op::Payload` into the case block's parameters on the taken edge only. Edges, calls and returns move value registers alongside word registers; parallel copies stage through temporaries of the right file. Unit operands of a constructor read their own value register, which always holds `()`. `Exit::Unreachable` becomes the new `Op::Unreachable`, an internal `SHK-T001`. A function may take or return an ADT; `Executable::call` and `main` still exchange only scalars, so `prepare_main` refuses a `main` whose result is an ADT, which the evaluator then runs on `auto`.

6. **Scope at Phase 1c.** [ADR 0428](0428-or-pattern-and-reachable-plot-lowering.md) adds or-patterns and preserves the rule that a false guard advances to the next arm. At the time of this decision the lowerer rejected or-patterns, ranges, `name @ p`, slices, string prefixes, struct update and default-field literals, first-class constructors, Strings and every non-scalar primitive.

## Consequences

- `--pipeline auto` now runs effect-free programs with structs, enums and `match` on Core; any program that prints still falls back, as before.
- #464 can instantiate the generic declarations at concrete sites without touching the tree builder, which only reads closed instance types. #466 adds closure captures as further columns' sources; the matrix needs nothing new.
- Duplicated subtrees can grow with many overlapping wildcard rows (Maranget's trade-off); bodies are never duplicated, and guards are duplicated only on paths that reach them.

## Verification

```sh
cargo test -p shiki-interpreter --test ir_match --test ir_vm --test ir_lower --test ir_verify_dump
cargo test -p shiki-interpreter --lib ir::
cargo test -p shiki-cli --test selfhost_ir
# Reproduce by hand (the guard of the second arm divides by zero):
target/debug/shiki run --pipeline core match.shiki
target/debug/shiki build match.shiki --target core-ir
```

`tests/ir_match.rs` checks a nested `Option[Result[Int, Int]]` match whose scrutinee call appears once and is switched on once, guards that trap only when reached (`SHK-R002` at arm 2's `x / k`, `SHK-R001` at arm 3's `x * m`), `Result[(Option[Int], Int), Bool]` with literal sub-patterns, user structs and enums with unit, tuple and named-field variants (qualified, unqualified and `.Variant`), early `return` inside a guard and an arm, generic and recursive ADTs, `is` and let-else. Every program verifies, dumps deterministically and agrees with the evaluator on values, trap code, span, message and backtrace.
