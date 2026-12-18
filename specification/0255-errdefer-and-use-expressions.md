# 0255 — Failure-Only Cleanup (`errdefer`) and Callback Flattening (`use`)

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#449](https://github.com/ks250206/shiki-lang/issues/449)

## Context

1. Shiki's `defer { ... }` always runs on scope exit, forcing rollback or multi-step initialization cleanup to track a mutable boolean flag (`let mut committed = false; defer { if !committed { ... } }`).
2. Shiki's effect handlers (`Op.handle`, `Console.capture`), synchronization primitives (`Mutex.with`, `Semaphore.with`), and user-defined resource guards accept callbacks, causing deep rightward drift when composed.

Both features must preserve 100% Edition 2026 compatibility:
- Neither `errdefer` nor `use` is added to `RESERVED`.
- `<-` is not added as a new lexer token, so expressions such as `x < -1` keep their exact Edition 2026 meaning.

## Decision

1. **`errdefer { ... }` (Zig-style failure-only cleanup)**:
   - Parsed as a contextual statement (`ExprKind::Unary("errdefer", Box::new(block))`) mirroring `defer { ... }`.
   - Shares the same lexical cleanup stack and LIFO order as `defer { ... }`, so interleaved `defer` and `errdefer` statements execute in exact reverse registration order.
   - Executes only when its enclosing block exits with:
     - an `Err(...)` value (whether via `?` propagation, explicit `return Err(...)`, or a tail `Err(...)` expression), OR
     - a runtime trap / panic, OR
     - async task cancellation (`SHK-R006`, running under the cleanup grace period).
   - Does not execute on normal completion with non-`Err` values (`Ok(...)`, `()`, scalars, etc.) or on `break`/`continue` out of an enclosing loop.
   - Enforces the same static restrictions as `defer`: disallowed in contracts, `@no_alloc`, and ghost code; cannot `return`, `?`, `break`, or `continue` out of the cleanup block; respects affine ownership rules.

2. **`use` expression (Gleam-style callback flattening)**:
   - Contextual statement in blocks: `use [param1, param2, ...] <- callee`, recognized only when `use` is followed by adjacent `<-` (`<` immediately followed by `-`) at nesting depth 0 on the same line.
   - Pure syntactic desugaring: wraps the remaining statements and tail expression of the enclosing block into a closure `fn(param1, param2, ...) { <rest> }` (supporting pattern destructuring such as `use (a, b) <- ...` and 0-parameter `use <- ...`) and injects it into `callee`:
     - For calls/methods (`f(a, b)`, `obj.m(a)`): replaces a single top-level `_` placeholder argument if present (e.g., `use <- Op.handle(_, handler)`), otherwise appends the closure as the final argument (e.g., `use x <- with_resource(arg)`). More than one `_` is rejected with `SHK-P001`.
     - For bare callees (`use x <- with_default`): invokes `with_default(fn(x) { <rest> })`.
     - Transparently unwraps leading `await` and postfix `?`, so `use n <- await Mutex.with(m)` and `use x <- with_tx(db)?` inject the closure into the underlying call.
   - Interleaves cleanly with `let ... else` in exact source order.
   - In the type/effect checker, a `use`-synthesized closure inherits the expected callback's effect row (combining enclosing effects with any handled effect labels when the callback slot is row-polymorphic, and adopting `async_callback` when the slot requires an async callback) while still rejecting unhandled effects in closed/pure callback slots.

## Consequences

- `errdefer` and `use` have identical semantics across interpreter, native, wasm, and JavaScript targets (including `async` functions and cancellation).
- `shiki fmt` formats `errdefer { ... }` and `use ... <- ...` idempotently without fusing unrelated `< -` operators.
- Edition 2026 identifiers named `errdefer` or `use` remain valid.
