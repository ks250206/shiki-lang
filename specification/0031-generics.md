# ADR 0031 — Explicit type arguments, trait bounds and generic receivers

This extends [ADR 0002](0002-typed-map.md), [ADR 0003](0003-modules-traits-playground.md) and [ADR 0019](0019-checked-records.md). It keeps nominal dispatch, value semantics and explicit effects. All type arguments are erased after checking.

## Calls

A direct call to a declared function may supply its complete type argument list in declaration order. Resolve these types in the caller's module and type parameter scope. Substitute them in the parameter and result types and impose the same trait, copyability and effect obligations as for inference. An omitted list continues to infer fresh types. Calls through a pipeline and direct async calls use the same rules. An explicit list requires an argument list, including `x |> f[T]()`. This preserves indexing in `x |> f[0]`. There are no partial type argument lists or implicit conversions.

A local binding shadows a function. If the callee is local, `fs[i](x)` first indexes a value, even when `i` also names a type. Otherwise `f[T](x)` denotes an explicit instantiation. Bare indexing does not require a type. A call to a function-valued local has no type parameters of its own.

## Traits and implementations

`T: A + B` is a conjunction. Resolve every bound by trait identity and check each at the call site, including when another generic function forwards its own parameter. The body may use methods provided by any of the bounds. Reject duplicate bounds, missing obligations and method calls ambiguous between bounds. Each method retains its declared effects.

In `impl[X, Y] R[X, Y]` and `impl[X, Y] Trait for R[X, Y]`, all receiver parameters must be bound once in order. Their names can differ from the data declaration. Substitute the full receiver for `Self`, check the body once with rigid parameters, then freshen the signature and unify its first parameter with the receiver at each call. A `Self` literal retains every argument of the current receiver. Method dispatch is still unique per nominal type and method name. Like generic functions, generic methods require copyable type arguments. Use a concrete function to consume an affine container holding an affine payload, such as `Box[Ticket]`. The defining module owns the implementation. Concrete specializations and extra method parameters are outside this grammar.

An implementation can constrain its parameters, for example `impl[T: A + B] A for Wrapper[T]`. Each method inherits the constraints. Using the implementation through another bound also requires every predicate, including predicates on marker traits with no methods. The check terminates by descending through proper type arguments and visits each receiver node and required trait at most once per obligation. Constraints cannot select between competing implementations.

## Contracts

An ordinary generic record with an invariant lowers to a pure constructor over the same parameters. `R.try_from[T](fields)` returns `Result[R[T], String]`. Check the condition as a pure Boolean with rigid type parameters in the field environment. Evaluate it once per construction. Only the successful branch may produce the internal validated literal. Ordinary literals and automatic codecs cannot bypass this rule. A false predicate returns an error. A trap stays a trap. This is a runtime check, with no claim of universal solver verification.

The [regression suite](../crates/shiki-interpreter/tests/generics.rs) exercises both accepted and rejected cases, including imports, indexing under shadowing, forwarded bounds, constructor bypasses, effects and affine values.

The [portable example](../tests/conformance/generic-contracts.shiki) also runs under the interpreter, native and Wasm backends in CI.
