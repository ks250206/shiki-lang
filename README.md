# Shiki（式）

**Express. Compose. Compute. Prove.**

A language for science, engineering, and verified intelligence.

Shiki is a proposed statically typed, expression-oriented, general-purpose programming language inspired by MoonBit, Lean 4, Dafny, and scientific computing languages.

## Design pillars

- **Type Native** — static types, ADTs, traits, immutable-by-default values, GC.
- **Proof Native** — contracts, refinement types, SMT-based verification, and a proof kernel.
- **AI Native** — typed LLM interfaces, structured compiler diagnostics, proof holes, and agent-friendly tools.
- **Science Native** — tensors, SIMD, BF16, physical units, numerical methods, and scientific data.
- **Wasm Native** — portable execution with native, JavaScript, and GPU backends planned.

## Specification

[**Shiki Language Specification / 言語仕様書**](SPECIFICATION.md)

The specification covers syntax, types, semantics, memory management, effects, concurrency, formal verification, scientific computing, standard libraries, AI integration, compilation, tooling, package management, and implementation milestones.

## Example (proposed syntax)

~~~shiki
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}
~~~

## Status

**Pre-implementation design draft.** The examples describe intended syntax, not a currently available compiler. Implementation begins with a Rust-based reference interpreter and static type checker. See section 14 of the specification for milestones and acceptance criteria.

Shiki is unrelated to the existing Shiki syntax highlighter.

## License

See [LICENSE](LICENSE).
