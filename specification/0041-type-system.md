# ADR 0041 — Aliases, associated types and constant dimensions

This extends [generic calls and implementations](0031-generics.md). Type arguments and type aliases are erased after checking. No new host capability, runtime dispatch rule or reserved word is introduced.

## Type aliases

`type Name[parameters] = type` introduces a transparent spelling in the type namespace. The parameters are optional. Public aliases follow module export rules. Expand referenced aliases before their users, including forward references. Reject cycles even in unused declarations. Bound alias dependency traversal to 64 active aliases. Bound the substituted tree at each expansion to 4096 nodes and depth 96. Check type arguments by kind, preserve nominal identity, and derive affine slot restrictions from expanded field types. An alias introduces no value constructor or new implementation owner. A newtype remains nominal.

## Associated types

A trait may declare `type Item`. Every implementation of that trait must bind it exactly once using `type Item = T` or another copyable type in scope. Its associated bindings can use the receiver parameters. Binding definitions cannot depend on other projections. `Self.Item` in a method signature or body names that binding. Require exact agreement after substitution, including effects. In a generic function, `S.Item` requires a unique bound providing Item. Keep the projection rigid inside the function. At a call, constrain a fresh type variable by the implementing receiver, including when that receiver is inferred from a later argument. Forwarded parameters retain the trait identity of their projection. Reject unknown or ambiguous names.

## Constant generics

`const N: Nat` is a type-level parameter. A corresponding argument is an unsigned decimal literal in 0 through 4294967295 or a declared constant parameter. Ordinary type arguments and constant arguments cannot substitute for one another. Functions may infer constant arguments. A function parameter that remains unconstrained after inference requires explicit arguments. These constants are indices and have no runtime variable binding or arithmetic syntax.

Tensor annotations may use constant dimensions. Construct tensors from concrete dimensions. A function body must type-check for all compatible shapes. Matrix multiplication requires identical inner dimensions and dtype. Transpose swaps dimensions. A symbolic least-squares call requires provable equality or known admissible rows and columns. Keep the existing limits of rank 1 through 8, positive dimensions and at most 1048576 elements. Check known factors before substitution and concrete call results after substitution. Validate the size of each actual matrix product again before allocating an intermediate, including when the function returns only a scalar.

See the [positive and negative tests](../crates/shiki-interpreter/tests/type_system.rs) and the [portable matrix example](../examples/type_system.shiki).
