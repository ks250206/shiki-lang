# ADR 0020 — Nominal markers and affine records

An unrefined scalar `newtype Tag = Unit` has the explicit constructor `Tag(())` and accessor `.value()`. No conversion is implicit. A declaration with `where` retains its checked constructor. State parameters can be phantom. The declared result or an annotation must determine them.

`affine` is contextual before `struct`. Only the defining module can construct the record, even with public fields. This module is trusted to implement its transitions. Each read of an immutable affine binding consumes the entire value, including projection, printing and pattern matching. Discarding it is legal. A tuple, Option or Result is affine if any component is affine.

Track moves by declaration, deferring copy requirements until type inference finishes. Branches begin with the same state after evaluation of the condition or scrutinee. A binding moved on any path that continues is unavailable afterwards. Short circuiting conservatively includes moves on the right. Handles local to an iteration are fresh. Reject consumption of outer handles in repeated conditions, bodies and guards. A failed guard must leave its payload available to later arms.

This subset excludes mutable handles, capture by closures, contract reads, affine record invariants, automatic codecs and affine arguments to user generics. Ordinary records, enums and reusable collections admit only copyable payloads. A function may explicitly consume and return handles. Its type itself is copyable. No change to the runtime representation is needed.

The guarantee is per checked binding. It does not imply eventual close, unique external identities, rollback after traps, safe device behavior or cleanup on cancellation. The example simulates numeric readings locally. See the [guide](../docs/src/content/docs/guide/typestate.md).
