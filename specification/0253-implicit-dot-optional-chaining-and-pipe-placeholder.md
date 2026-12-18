# 0253 — Implicit Dot Enum Variants (`.Variant`), Optional Chaining (`?.`), Lazy Nullish Coalescing (`??`), and Pipeline Placeholder (`_`)

- **Status:** Accepted
- **Date:** 2026-12-18
- **Tracks:** [#447](https://github.com/ks250206/shiki-lang/issues/447)

## Context

Everyday Shiki code frequently repeats known enum type names (`OrderStatus.Pending`), nests `.and_then(...)` / `.unwrap_or_else(...)` chains on `Option` values, and wraps piped calls in closures whenever the piped value belongs in a non-first argument position.

All four additions must preserve 100% Edition 2026 compatibility:
- No new reserved keywords are added.
- Existing `Result?.member` and `Option?.member` early-return try expressions remain unchanged.
- Existing double-try `expr??` expressions remain unchanged.
- Existing `x |> f(a, b)` pipelines (prepending `x` as the first argument) remain unchanged.

## Decision

1. **Implicit dot enum syntax (`.Variant`, `.Variant(...)`, `.Variant { ... }`)**:
   - In expression positions with an expected enum, `Option`, or `Result` type (annotations, function arguments, `return`, struct fields, `==`/`!=`, `if`/`match` branches, array literals), `.Variant` resolves against the expected type and elaborates to the canonical qualified variant constructor (`Var`, `Call`, or `Call(_, [Struct(...)])`).
   - In pattern positions (`match`, `if let`, `while let`, `let ... else`, `is`), `.Variant`, `.Variant(p...)`, and `.Variant { f, .. }` resolve against the scrutinee type and record a canonical replacement in `Globals.pattern_rewrites`, preserving exhaustiveness checking (`coverage.rs`) and working uniformly on interpreter, native, wasm, and JavaScript targets.
   - Multiline continuation (`continuation_ahead`) only treats `.lowercase` and `.0` as method/field continuations; a new line starting with `.Uppercase` starts an implicit enum variant expression.
   - Missing or non-enum expected types report `SHK-T003`.

2. **Optional chaining (`?.`)**:
   - When `base?.field` or `base?.method(args)` has a `Result` receiver, it remains early-return try (`(base?).member`).
   - When `base` has type `Option[T]` and the expression is outside an `Option`-returning function, or is inside an optional-chaining context (LHS of `??`, outer `?.`, or `Option`-hinted position), it elaborates to a lazy `match base { Some(@opt) => ..., None => None }` that flattens an already-`Option` member/return type (so `user?.profile?.nickname` yields `Option[String]`, never `Option[Option[String]]`) and skips evaluating method arguments on `None`.

3. **Lazy nullish coalescing (`??`)**:
   - Disambiguated from double postfix try (`expr??`) at parse time: adjacent `??` followed by an expression starter on the same line (or after whitespace + newline) parses as right-associative binary `??` (precedence 3, above `|>` and below `||`).
   - Elaborates to `match lhs { Some(@coalesce) => @coalesce, None => rhs }` (`Option[T] ?? T -> T`, `Option[T] ?? Option[T] -> Option[T]`, or diverging RHS such as `return`/`panic`), evaluating `rhs` strictly lazily.

4. **Pipeline placeholder (`_`)**:
   - In `lhs |> target(args...)`, a single top-level `_` argument places `lhs` at that parameter position (`text |> Regex.replace("^\\s+", _, "")`).
   - When `_` appears past index 0, the parser binds `{ let @pipe = lhs; target(..., @pipe, ...) }` so `lhs` is still evaluated left-to-right before preceding arguments.
   - More than one `_` in a single pipe target is rejected with `SHK-P001`.

## Consequences

- All four features elaborate into standard AST nodes (`Match`, `Block`, `Var`/`Call`/`Struct`, canonical `Pattern`) before backend lowering, guaranteeing identical semantics across interpreter, native, wasm, and JavaScript.
- `shiki fmt` preserves `.Variant`, `?.`, `??`, `expr??`, and `|> f(..., _)` idempotently.
- LSP completion supports `opt?.` member lookup and prefix `.` enum variant suggestions.
