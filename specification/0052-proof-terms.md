# ADR 0052 — Recursive datatypes, linear proof terms and Lean export

This extends [0035](0035-verification.md) and [0045](0045-proof.md). The native CLI retains its solver-trusted path and the separate [equality kernel](0011-kernel.md).

## Recursive datatypes in the Z3 verifier

A finite algebraic datatype can refer directly to its own concrete specialization. At least one constructor must have no recursive field. Nonrecursive field sorts are resolved before assigning the datatype ID. Each direct self-reference then uses that ID in the SMT-LIB datatype declaration. This supports a list of a concrete payload type and a tree with several children of the same type. It imposes no depth bound on values. Indirect cycles, unbounded specialization, types without a finite base constructor and unsupported fields yield `unknown`. The existing expansion limits for different sorts still apply.

A domain predicate checks immediate fields under their constructor tests. It skips direct self-edges. At every recursive child selected by a pattern, the verifier assumes the predicate for that child under the conjunction of **all** enclosing constructor tests. Thus a selector on the wrong constructor cannot constrain an unrelated path. This represents all concrete finite values. Unobserved data may be overapproximated, as may abstract loop states. Counterexamples remain candidates. The [Lean tree model](../formal/Shiki.lean) proves that the payload bound of a legal tree holds at every node reachable by such selections. It does not establish equivalence with the implementation.

Recursion of a function still needs a decreasing integer measure. Recursive datatypes use Z3, with `trust` equal to `solver-trusted`. They are outside the arithmetic kernel.

## Linear proof terms

`prove --proof-terms` or `check --profile verified|strict --proof-terms` selects the same functions as normal verification. Closed finite binary64 expressions can be reduced before generating the linear queries. At least one SMT query is required. The normal Shiki proof checker also runs and axioms are rejected. A successful report has `status` equal to `kernel_checked`, `trust` equal to `kernel`, `proofSystem` equal to `linear-integer` and no solver. No external process supplies or checks a solver answer. Unsupported syntax, exceeded budgets, integer representation overflow, failed search or invalid evidence fail the command without fallback. Failure to find a proof does not imply that a counterexample exists. Solver timeouts do not apply to this mode.

The [lowering pass](../crates/shiki-cli/src/prove/terms/smt.rs) accepts only generated Int and Bool declarations, nullary SSA definitions, assertions and a final check-sat. It rejects unknown symbols, redefinitions, wrong sorts or arities, unrecognized commands and trailing input. Operations comprise addition, subtraction, multiplication by a constant, ordered integer comparisons, equality, disequality, Boolean connectives and conditionals. A Boolean input is represented by the predicate `u ≤ 0` for a fresh integer, which admits both truth values. Integer conditionals introduce a fresh variable constrained to the selected branch's result. There are no unguarded assumptions about the value of either alternative.

The conjunction of assertions includes the disjunction of reachable violations. The checker expands that formula into a disjunction of branches, each a conjunction of affine rows `r(x) ≤ 0`. It reduces strict integer comparisons via `x < y ↔ x - y + 1 ≤ 0`, negates a row via `1 - r(x) ≤ 0`, and splits equality into two inequalities. A branch is refuted by one nonnegative integral multiplier for each row. The [arithmetic kernel](../crates/shiki-cli/src/prove/terms/linear.rs) checks that the weighted sum has zero coefficient for every variable and **strictly positive** constant. A sum of true inequalities with those multipliers would give a positive integer less than or equal to zero. Every branch needs a refutation. Missing, extra or all-zero vectors fail.

Strict verification additionally generates a separate satisfiability query for functions with input requirements. A point must satisfy every row of at least one branch of that query. It includes auxiliary variables in creation order. Without such a query, there must be no point. This prevents a vacuous strict result obtained by inconsistent preconditions.

A bounded Fourier–Motzkin search produces candidate multipliers and reconstructs integral points by back-substitution. It is incomplete over integers. Its output always goes through the kernel. The search algorithm is outside the trusted base. The trusted base includes type checking, symbolic execution, the SMT subset parser, normalization and the arithmetic checks.

Each SMT script is limited to 128 KiB, with expression nesting through depth 32, 16 variables including auxiliary ones, 128 branches, 128 rows per branch and 32,768 expansion steps. Search allows 8,192 elimination pairs per query. Intermediate arithmetic uses checked signed 128-bit integers, multipliers are unsigned 64-bit integers and witness coordinates are signed 64-bit integers.

## Certificates and Lean 4

`--proof-terms --emit-certificate` writes schema 2 JSON containing the compiler version, profile, trust, ordered SHA-256 source digests, and ordered queries. Each query contains a name, file index, SMT-LIB text, optional precondition script, optional witness, and `refutations` matrix. The size limit is 16 MiB. `--proof-terms --certificate FILE` compares all metadata and scripts against checked sources and validates the supplied witness and multipliers directly. The checker parses only regenerated scripts. A different valid witness or positive rescaling of a proof is acceptable. Source changes, altered queries and missing or trailing proofs are rejected. Existing schema 1 solver replay remains a separate operation. Neither format authenticates an author.

`--proof-terms --emit-lean` emits standalone Lean 4 source after checking the terms. It may be combined with `--certificate FILE`. The file includes [arithmetic lemmas](../formal/Shiki/Linear.lean), source and query digests, and the following theorems in query order.

- `admissibleN`, when applicable, checks the supplied input witness against the precondition query.
- `refuteN_K` combines the nonzero weighted rows of branch K and derives a contradiction using only their sum.
- `noViolationN` separately proves the negation of the original conjunction of assertions using the SSA definitions and Lean's `omega`, before conversion to affine branches.

Only numeric identifiers and validated numbers enter generated terms. Export itself makes no claim that Lean accepted the file. Check it with the version in `formal/lean-toolchain`. The generated theorems cover the SMT queries, excluding erased Shiki theorem declarations. Lean checks the resulting statements and proofs. The correspondence from source to these statements and the Rust implementation remain unproved.

See the [examples](../examples/proof-terms.shiki), [recursive enum](../examples/recursive-adt.shiki), [solver tests](../crates/shiki-cli/tests/proof.rs) and [independent replay and Lean tests](../crates/shiki-cli/tests/proof_terms.rs).

## Closed binary64 computations

The proof-term translator can evaluate closed finite binary64 comparisons, sign changes, absolute values, square roots, remainders and conversions with literal rounding modes. The trusted lowering includes evaluation of these expressions with the runtime's primitive operations. The schema 2 query additionally records the ordered `ieee` claims for such steps. Replay regenerates and compares every claim. Only regenerated values enter Lean output. Symbolic binary64 inputs and unsupported operations remain outside the linear proof-term fragment.

The [Lean definitions](../crates/shiki-cli/src/prove/terms/ieee.lean) represent finite values as signed integer multiples of 2⁻¹⁰⁷⁴. Independent `ieeeN_K` theorems check the actual bit-pattern claims via kernel reduction. Rounding compares distances between adjacent representable candidates, with explicit tie breaking. The square-root check compares the input with the squared midpoint and preserves the sign of zero. Remainder uses integer truncating remainder with the dividend's sign. Neither machine floating operations nor a solver are used by these Lean checks.

[ADR 0095](0095-proof-terms-and-lean4-export.md) extends `--proof-terms` beyond this fragment with an explicit trust ladder (`--trust`, `--solver`), schema 3 certificates, independently rechecked Z3 proof trees and Lean 4 export of general verification conditions. Without `--trust` the behaviour above is unchanged.
