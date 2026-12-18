# 0256 — Pure User-Defined Function Calls in `comptime { ... }`

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#450](https://github.com/ks250206/shiki-lang/issues/450)

## Context

Previously, `comptime { ... }` blocks were folded exclusively during syntax parsing (`shiki-syntax/src/comptime.rs`), which meant they could not call user-defined functions (same-module or imported) and were restricted to `Int`, `Bool`, `String`, `Unit`, and 1D arrays of those types. Building lookup tables (such as CRC32 tables or precomputed math tables) or running compile-time configuration validators required writing macros instead of normal Shiki functions.

Because Shiki's type and effect system statically guarantees purity (`effects {}`), any pure user-defined function (same-module or imported) is deterministic and free of host I/O or ambient state.

## Decision

1. **Two-tier `comptime { ... }` evaluation**:
   - **Tier 1 (syntax-level, unchanged)**: `comptime { ... }` blocks inside macros, standalone expressions, `const` initializers, or simple literal/const expressions continue to fold during parsing (`shiki-syntax/src/comptime.rs`).
   - **Tier 2 (post-check pure evaluation)**: When a `comptime { ... }` block in a function or method body uses constructs beyond Tier 1 (such as pure user function calls, imported pure functions, methods, structs, enums, tuples, fixed-width integers, floats, chars, or nested arrays), `shiki-syntax/src/constant.rs` substitutes any in-scope `const` references (`#414`) inside the block and records its span in `Program.deferred_comptime` (propagated across modules by `link.rs`).

2. **Static purity and isolation checks (`SHK-C001`)**:
   - During type checking (`shiki-interpreter/src/check.rs`), deferred `comptime { ... }` blocks are checked in a strictly isolated context:
     - Outer runtime locals and parameters are hidden (capturing a runtime variable reports `SHK-C001`).
     - Allowed effects are reset to pure `effects {}` (calling any effectful function, including inside dead branches, reports `SHK-C001`).
     - `async`/`await`, `yield`, `defer`, `errdefer`, `return`, `?`, outer `break`/`continue`, direct `for`/`fn` literals, and generic type parameters are rejected directly inside `comptime { ... }` with `SHK-C001` (pure functions called from `comptime` may freely use `for`, `match`, `return`, `?`, closures, etc.).

3. **Bounded compile-time execution and materialization (`SHK-C002` / `SHK-C003`)**:
   - Immediately after type checking, `Checked::evaluate_deferred_comptime` executes each deferred block in a bounded `Vm` with zero host permissions, step budget (`200_000`), recursion depth cap (`64`), array length limit (`1,024`), string length limit (`64 KiB`), and total value byte limit (`256 KiB`).
   - Exceeding any budget reports `SHK-C002`. Runtime traps inside `comptime` (division by zero, overflow, out-of-bounds indexing, `assert` failure, `panic`, non-finite float) report `SHK-C003`.
   - The resulting value (`Unit`, `Bool`, `Int`, `F64`, `Char`, `String`, fixed-width integers `I8..U128`, narrow floats, `Array`, nested `Array`, tuples, `Option`, `Result`, user `enum` variants, and user `struct` values) is materialized into a pure AST expression recorded in `Globals.rewrites`, so interpreter, native, wasm, and JavaScript targets all embed the precomputed constant without invoking the helper functions at runtime.

## Consequences

- Lookup tables (e.g., CRC32 tables, trig tables) and compile-time config checks (`comptime { assert validate(LIMIT) }`) can be written as ordinary pure Shiki functions (in the same module or imported modules) and evaluated at compile time across all four execution targets.
- Existing `comptime` and `macro` diagnostic contracts (`SHK-C001`, `SHK-C002`, `SHK-C003`) remain preserved.
