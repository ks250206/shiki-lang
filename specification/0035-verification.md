# 0035 — Algebraic contracts, dependent indexing and temporal checks

This extends [0007](0007-verification.md) and [0011](0011-kernel.md). Solver reports, replayed logical proofs and finite-state results retain separate scopes and trust boundaries.

## Algebraic data in contracts

The native verifier translates concrete nonrecursive enums, plain structs, tuples, Option and Result into SMT datatypes. It specializes the declared fields of generic data at the inferred type. Parameters, values at loop heads and induction results carry constraints on the Int fields of the active constructor. Bool fields need no extra constraints. String equality, disequality and pattern matching use injective UTF-8 hex encoding. Other string operations are outside the fragment.

A constructor evaluates its arguments in source order. Record packing uses declaration order. Tuple projections and irrefutable bindings refer to the corresponding constructor fields. The Option and Result predicates inspect the tag. The fallback argument to `unwrap_or` is evaluated even for Some and Ok. Pattern matching selects the first matching arm whose guard succeeds. A selector is observable only under the corresponding constructor test. Guard obligations are restricted to matching paths where previous arms failed, body obligations to the selected arm. The verifier also generates an exhaustiveness obligation. Counterexample reports map generated constructor symbols back to Shiki names.

An unsupported field, recursive expansion, affine or invariant-bearing record, unresolved payload, or exhausted expansion budget causes an unknown result. A model may still describe an abstract loop state. Successful SMT checks remain solver-trusted. Executable code retains runtime contract checks.

## Value-indexed logical types

The telescope of a theorem or axiom admits `v: Vector[Nat, N]` and `i: Fin[N]`. Here `N` is a logical natural sum over earlier bindings. The vector has length N and the index ranges over [0, N). Length zero admits no index. The type names are contextual within logical binders.

The natural projection `v.len()` reduces to the normalized index N. A read `v[i]` requires a vector and a finite index with definitionally equal normalized bounds. The resulting natural atom is keyed by the identities of both variables. Different vectors or different indices do not become definitionally equal. There is no implicit conversion from an arbitrary natural to a finite index. Coefficients and constants are checked for overflow during normalization.

Application substitutes actual bindings in declaration order and checks every resulting dependent sort and premise. Certificate replay performs the same checks against the original declarations. The existing certificate schema and erasure semantics apply. These are logical parameters, with no runtime indexing operation or solver in conversion.

## Temporal properties of finite machines

Schema 1 optionally accepts `temporal`, an ordered array of at most 32 properties. Each property has an `op` and a nonempty `states` array of at most 65,536 declared names. The predicate holds when the current state is a member. All maximal paths count, including every infinite repetition of a cycle. No fairness is assumed. Terminal states may equivalently stutter forever.

- `AG` requires the predicate in every reachable state.
- `AF` requires it at some position on every path from the initial state, counting the current position.
- `AGAF` requires AF from every reachable state.

Breadth-first safety and deadlock checks retain priority. AG checks the reachable set in breadth-first order. AF searches the induced graph excluding targets. An avoiding path ending at an original terminal or containing a cycle is a violation. An iterative depth-first traversal distinguishes active and completed nodes. AGAF repeats this search with every reachable root, sharing completed nodes. No shortest-path claim is made for liveness witnesses.

A violation records the zero-based property index, property and trace. For AF and AGAF, `from` marks the beginning of the avoiding suffix. A cycle witness repeats the state at `loopStart` as its final entry. A terminal witness ends at an original terminal. Results concern the supplied finite machine only.
