# 0007 — Checked refinements and solver-trusted verification

Scalar `newtype` declarations lower to a nominal record whose field cannot be spelled in user code, a fallible constructor and an accessor. The predicate over `self` is checked in a pure context. The supported base types are Int, F64 and Bool. Construction produces a Result. Generated executables keep dynamic checks.

A while invariant holds initially and after normal iterations. Its measure must be nonnegative and strictly decrease on each completed iteration. A for annotation is checked at each yielded element, comparing consecutive measures. A function measure decreases against its most recent active invocation. Failed dynamic checks report SHK-R004.

The native CLI checks annotations on pure, monomorphic Int/Bool functions with SSA terms in SMT-LIB. It guards checks by control-flow paths, models signed division by truncation, and proves absence of each arithmetic overflow. It checks invariant initiation and preservation, havocs mutable locals at loop heads and uses the invariant and negated guard at exit. Direct recursion uses the induction hypothesis only under a decreasing measure and satisfied preconditions. Without a measure loop verification is partial correctness. Runtime resource limits are outside this model.

Only an unsatisfiable violation query yields proven. A model is a counterexample candidate and may describe an unreachable abstract loop state. A timeout, missing Z3, unsupported construct or inconclusive answer prevents verified status. Unannotated functions remain typed. A file with no proof targets cannot pass the verified profile. The trust boundary includes the translation and Z3. The Lean model proves separate loop and checked addition rules.
