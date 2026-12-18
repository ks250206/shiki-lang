# 0254 — Inline `is` Pattern Predicates, String Prefix Patterns, Chained Comparisons, and `in` Membership Operator

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#448](https://github.com/ks250206/shiki-lang/issues/448)

## Context

Everyday control flow, validation, and contract expressions in Shiki often require verbose boilerplate:
- Testing whether a value matches a pattern without writing a full `match ... { pat => true, _ => false }`.
- Splitting string prefixes such as `"Bearer " .. token` without manual `starts_with` + `strip_prefix` + `match`.
- Writing range bounds like `0 <= i && i < n` instead of `0 <= i < n` (and risking double-evaluating complex middle expressions).
- Testing membership in ranges, collections, maps, and strings via `x in container`.

All four additions must preserve 100% Edition 2026 compatibility:
- Neither `is` nor `in` is added to the reserved keyword table (`RESERVED` remains unchanged); both are contextual infix operators, so existing identifiers named `is` or `in` remain valid.
- Existing operator precedence entries in `OPERATORS` remain unchanged.

## Decision

1. **Inline `is` pattern predicate (`expr is pattern`)**:
   - Parsed as a contextual infix operator at ordering comparison precedence (precedence 7, tighter than `==`/`!=` at 6, non-associative, right-hand side parsed as a `Pattern`; in condition headers where struct literals are disallowed, top-level `{ ... }` is not consumed as a struct pattern so `if s is .Pending { ... }` parses unambiguously).
   - Desugars directly to `match expr { pattern => true, _ => false }`.
   - Supports arbitrary Shiki patterns including implicit `.Variant` (`status is .Pending | .Running`), `Some(n)` with literal/range subpatterns, struct/tuple patterns, and string prefix patterns (`header is "Bearer " .. _`), and works in `if`, `&&`/`||`, `!`, and `requires`/`ensures` contracts (`shiki prove`).
   - Bindings inside `pattern` are local to the match arm and do not escape into the enclosing scope.

2. **String prefix patterns (`"prefix" .. rest`)**:
   - Added `PatKind::StrPrefix(Text, Box<Pattern>)` for a string literal prefix followed by `..` and a tail pattern (`ident`, `_`, literal, or nested `StrPrefix`).
   - Type-checks both the scrutinee and tail sub-pattern as `String`.
   - Runtime semantics match when the scrutinee starts with the exact literal prefix, binding the tail after the prefix (UTF-8 byte offset on interpreter/native/wasm; UTF-16 code-unit length on JavaScript — exact prefix character parity across all targets, including Unicode/CJK/emoji).
   - Exhaustiveness analysis (`coverage.rs`) treats empty-prefix `"" .. rest` as delegating to `rest` and non-empty prefixes as opaque constructors with the tail sub-pattern, so non-empty prefix matches still require a fallback arm (`_`) while duplicate identical prefixes are flagged as unreachable.

3. **Chained comparisons (`a < b <= c`, `a == b == c`)**:
   - Sequences of two or more ordering operators (`<`, `<=`, `>`, `>=` at precedence 7) or equality operators (`==`, `!=` at precedence 6) desugar left-to-right into short-circuiting `&&` conjunctions, while preserving ordering binding tighter than equality (`x < 5 == true`, `false == 3 in [1, 2]`).
   - Each middle operand is evaluated at most once: pure variable/literal middle operands (`Var`, `Lit`) are kept inline (preserving clean SMT/const AST shape for `shiki prove` and `const`), while complex middle expressions are bound once via `{ let @cmp = mid; ... }`.

4. **Membership operator (`x in container`)**:
   - Parsed as a contextual infix operator at precedence 7 (capturing trailing `..<` / `..=` range expressions at precedence 8 so `c in 'a'..='z' && ok` parses as `(c in ('a'..='z')) && ok`).
   - Elaborated in the type checker (`check/ergonomics.rs::membership_in`) by container type:
     - `lo..<hi` and `lo..=hi` ranges (for `Int`, fixed-width ints, `Float`, `Char`): `(x >= lo) && (x < hi)` / `(x >= lo) && (x <= hi)`, evaluating `x` once (kept inline for literals and immutable variables so `shiki prove` handles integer/fixed/float range contracts such as `requires i in 0..<n` directly).
     - `Array[T]`, `Sized[T, N]`, `Set[T]`, `EnumSet[E]`, `String`: `container.contains(x)` (evaluating `lhs` before `rhs` via a temporary binding for non-literal `lhs`, and providing bidirectional `Array[T]` expected type for array literals so `role in [.Admin, .Editor]` works seamlessly).
     - `Map[K, V]`: `container.contains_key(x)` (membership checks keys).
   - Unsupported container types report `SHK-T001`.

## Consequences

- All four features work identically across interpreter, native, wasm, and JavaScript targets, and `shiki prove` supports `is`, chained comparisons, and range `in` inside contracts.
- `shiki fmt` formats `is`, `in`, chained comparisons, and `"prefix" .. rest` idempotently.
- Edition 2026 compatibility checks (`compat.rs`) pass with zero changes to `RESERVED` or `OPERATORS`.
