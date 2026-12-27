# ADR 0454 — EnumSet in Wasm commands

2026-12-27 · #826

## Decision

Use the [component flags](0364-component-model-wit-first-and-interop-boundaries.md) implementation of `EnumSet`
in `wasm`, `wasip2` and `wasm-gc` commands. A missing EnumSet type or
method triggers the checked prelude retry. Include the definitions when
a source names `EnumSet`, including the prelinked numeric path. Reserve
the record only when declared. Reuse AVL balancing and traversal.
Compare unit variants by their tag when editing or searching this tree. Ordinary Set compares variant names,
which would put `Check` before `Start` in the command fixture.

Native AOT uses the same prelude. Its record descriptor identifies
`WgEnumSet` so the runtime compares keys and prints `EnumSet{…}` without
exposing the tree. The record layout and ABI are unchanged.

Native AOT lowers `x in s` to `s.contains(x)` for EnumSet. The three
Wasm targets still reject the `in` operator with `SHK-B001 unsupported
Core in` because their existing feature set disables collection membership
syntax. Use `s.contains(x)` on those targets.

## Verification

The [command fixture](../crates/shiki-cli/tests/fixtures/enum-set.shiki) lives with the CLI tests.
[Differential tests](../crates/shiki-cli/tests/selfhost_wasm_enum_set.rs)
compare the interpreter, Core Native executable and all three Wasm outputs,
including a 70-variant enum. They also run the ledger matrix driver.
A Stage 2 handoff fails the Wasm tests.

The Stage 2 Core request contains **6,585 functions** (+1 from the 6,584
in [ADR 0446](0446-v013-final-gate-and-measurements.md)). The fixture and the
ledger driver emitted directly on all three targets under `--pipeline auto`
with zero handoffs or fallbacks.
