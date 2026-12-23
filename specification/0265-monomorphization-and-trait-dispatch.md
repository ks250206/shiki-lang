# 0265 — Monomorphization and Trait Dispatch on the Core Path

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#464](https://github.com/ks250206/shiki-lang/issues/464), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 1c)
- **Builds on:** [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0260](0260-checked-to-hir-and-core-basic-lowering.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0263](0263-executing-verified-core-ir-on-phase0-vm.md), [ADR 0080](0080-dyn-trait.md) (trait objects)

## Context

Until now the Core path (ADR 0260, ADR 0263) rejected every generic function, trait and impl. Core functions must be closed (ADR 0258): no type parameter may remain. Phase 1c of #455 asks for two things. Reachable functions must be specialized per list of type arguments, and recursive instances must be reused rather than generated again. Static trait calls must be told apart from dynamic dispatch through `dyn Trait`. Values, traps and backtraces must still equal the legacy evaluator's.

## Decision

1. **HIR keeps generics; Core gets instances.** `lower_to_hir_with_traits(&Checked)` lowers free functions, impl methods and trait default bodies to `hir::Function`s. Free functions come first in source order, then impl methods (impl order, then method order), then default bodies (trait order, then method order). It also returns `hir::Traits`: every trait's method signatures (receiver `Self` = `TypeParamId(0)`), each method's default body, every trait impl (its type parameters, bounds, possibly generic target, and one method per trait slot, `None` for the default), and the inherent methods. `lower_to_hir` keeps its signature and drops the tables. The HIR changes are additive:
   - Type parameters of free functions, impls (blanket impls such as `impl[T: Score] Show for T`) and default bodies (`Self`) map to `IrTy::Param`; bounds become `hir::Obligation`s.
   - A call's type arguments are the explicit ones, or else they are inferred by unifying the callee's signature with the checked result type first, then with the argument types. The result type comes first so that `let s: dyn Score = id(true)` instantiates `T = dyn Score`, as the checker did.
   - `x.m()` becomes `Dispatch::Dyn { trait_id, method }` on a trait object, `Dispatch::Static { obligation, method }` on a bounded parameter or on a concrete type with an impl, and `Dispatch::Direct` for an inherent method. `method` is now the slot in `hir::Trait::methods` (it was an unused `FnId`). The checker's rewrite `x.m#Trait()` names the trait explicitly.
   - A value flowing into a `dyn` slot is wrapped in the new `ExprKind::Coerce`. Slots are function results, annotated `let`s, call arguments, block tails, `if` branches and `return`.

2. **Reachable worklist (`ir/mono.rs`).** `monomorphize(&hir, &traits, roots)` registers each closed `(HIR FnId, Vec<IrTy>)` pair in a `BTreeMap` together with its Core `FnId`, **before** its body is lowered. A FIFO queue then lowers the bodies. Direct and mutual recursion therefore reuse the registered id, and each pair is emitted at most once. Core indices follow discovery order: the roots, then each instance in the order its first call is lowered (ADR 0258's rule for monomorphization). The default `roots` are the free functions without type parameters, in declaration order, so programs without generics keep their Core indices and dumps byte for byte. `lower_reachable(&Checked, &["main"])` starts from named roots only. Functions and templates that no root reaches are never emitted. The body lowering of ADR 0260 (`lower/cfg.rs`) is unchanged apart from two things: it substitutes the instance's type arguments into every HIR type, and it asks a `Resolve` hook for callee ids.

3. **Instance provenance.** `core::Function::instance: Option<Instance { source: hir FnId, types }>` is set on every specialization with type arguments. `dump_core` prints it as `  instance h<source> [<types>]` right after the function header (after a `lifted` line, if any). Functions without type arguments print nothing new, so existing `shiki-core v1` dumps are unchanged. The Core name is the evaluator's frame name: `id` for a free function, `Int.score` for a trait method of `Int`, also for an inherited default body (`Int.twice`), and `Show.show` for a method of a blanket impl, whose runtime owner is `*`.

4. **Static versus dynamic trait calls.** Once the receiver type is closed, `Dispatch::Static` is resolved:
   - a concrete type selects the first impl whose target unifies with it and whose bounds hold, and becomes `Callee::Direct` of that impl's method instance, or of the default body instantiated with `Self` set to the receiver;
   - the trait's own object type (`T = dyn Score` satisfies `T: Score`, ADR 0080) stays `Callee::Dyn`.

   `Dispatch::Dyn` always becomes `Callee::Dyn { receiver, method }`, where `method` is a **trait method declaration**. A declaration is a bodiless Core function whose first parameter is the trait object (`self: dyn tr0`). It is emitted once per trait used as an object, for all methods, contiguously and in declaration order. Declarations are marked explicitly: `core::Function::declaration: Option<(TraitId, usize)>` names the trait and slot, and `dump_core` prints it as `  declares tr<trait>.<slot>`, after any `instance` line. Methods whose other parameters or result mention `Self` are not object safe and are rejected. `Coerce` becomes the new `Op::MakeDyn { value, methods }`. `methods[i]` is the instance that implements the trait's i-th declaration for the value's type. It is a logical table: no pointers, offsets or layout. Its behaviour is `MayTrap(Resource)`, like the other constructors.

5. **Verification.** `ir::verify` accepts a function without blocks if and only if it carries the declaration marker. Any other function without a body is still `MissingEntry`. A marker on a function with blocks, or one whose first parameter is not `dyn tr<trait>` or whose slot is not its position among that trait's declarations in FnId order, is `InvalidDeclaration`; a marker naming an unknown trait is `UnknownTrait`. Only `Callee::Dyn` may target a declaration: `Callee::Direct`, `Op::Closure` and `Op::Environment` naming one are `DeclarationTarget(f)`, and an `IrTy::Environment` of one is `InvalidEnvironment` as before. For `MakeDyn`, the result must be a trait object and the value must not be one: a trait object is two words (point 6) and `MakeDyn` wraps a single concrete word, so an object input is `ShapeMismatch("concrete value", ..)`. There must be exactly one method per declaration of the result's trait, in slot order; each method must have a body and no marker, its first parameter must equal the value's type, and its remaining parameters, result and effect row must equal the declaration's. ([ADR 0362](0362-native-basic-operations.md) amends this: the method's effect row may be a subset of the declaration's.) For `Callee::Dyn` on a trait object receiver, the method must be a declaration whose receiver type equals the receiver's. Arguments, result and effects are checked against the declaration as before. Every type in `instance.types` must be closed. The self-hosted reader, dumper and verifier (ADR 0264, `compiler/{ir,dump,verify}.shiki`) read and print `instance`, `declares` and `make_dyn` and apply the same rules in the same order; the shared corpus (`compiler/ir_corpus.shiki`) holds a lowered program with specializations, a generic closure and `dyn` dispatch, and its invalid variants.

6. **VM.** A trait object occupies two registers in `eval/numeric/core_ir.rs`: its concrete word in the value's own register, plus the index of its interned method table in a companion register. `MakeDyn` copies the word and fixes the companion in the frame image, because each site always builds the same table. Block arguments, call arguments and results move both words. A `Callee::Dyn` site reads the callee from the receiver's table at the declaration's slot and passes only the concrete word as the receiver. The call is the existing `CallSelf` mechanism, with the same depth limit (`SHK-R005`), polling and backtraces. Declarations compile to no code. `Executable::call` refuses functions whose parameters or result are not literals.

7. **Termination.** Pre-registration stops cycles over equal pairs, but polymorphic recursion such as `grow[T]` calling `grow[fn() -> T]` creates a new distinct pair at every step. `monomorphize` therefore enforces deterministic ceilings when an instance is first registered: a type argument may nest at most `MAX_TYPE_DEPTH` (32) constructors deep and hold at most `MAX_TYPE_SIZE` (256) nodes, and a program may hold at most `MAX_INSTANCES` (8192) Core functions. The first instance past a ceiling is `Unsupported { span, feature }` at the call that asks for it (`"instance type depth"`, `"instance type size"`, `"instance count"`). Because the worklist is FIFO and keys are ordered, that call, and so the error, is the same on every run.

8. **Closures (ADR 0267).** Lifted lambdas and function items are appended to the HIR after every declared function, in preorder, and are never roots. A lambda inherits the type parameters and bounds of the function it appears in, so a lambda inside a generic function is a template too: `H::Closure` asks `Resolve::lifted`, which specializes it with the type arguments of the enclosing instance, and its environment type and `Op::Environment`/`Op::Closure` name that Core instance. A function item forwards to a closed function and has no type parameters; a generic function used as a value is unsupported. `unify` and `subst` recurse into function types, so `fn make_fn[T](x: T) -> fn() -> T` instantiates per `T`.

## Consequences

- `shiki run --pipeline core|auto` now runs programs with generics, traits and `dyn` on Core, within the Unit/Int/Bool subset. The legacy evaluator is still used when anything else appears.
- Unsupported: generic traits, supertraits, associated types and constants, trait methods with their own type parameters, `local` or effects, derived impls and standard-library traits, generic inherent impls, generic functions used as values, trait objects captured by a closure, and upcasts between trait objects.
- **Known evaluator divergence:** `Vm::frame_name` looks a default body up in a `HashMap` of method owners. A default inherited by several impls is therefore named after an arbitrary owner, and the name can change from run to run. Core always names the frame after the receiver type (`Int.twice`). The parity tests use only frames whose evaluator name is stable. Making the evaluator deterministic is a separate fix.

## Verification

```sh
cargo test -p shiki-interpreter --lib ir::
cargo test -p shiki-interpreter --test ir --test ir_lower --test ir_verify_dump --test ir_vm --test ir_mono --test ir_closure --test guide
cargo test -p shiki-cli --test selfhost_ir
cargo test -p shiki-cli --test suite pipeline_fallback
# Reproduce by hand:
target/debug/shiki run case.shiki --pipeline core --format=json
target/debug/shiki build case.shiki --target core-ir
```

`tests/ir_mono.rs` covers the following, and compares every value and every trap (code, span, message and full backtrace) with the evaluator:
- `id`/`pick` instantiated with `Int`, `Bool` and `Unit` in one program: exact instance order, provenance and dump lines, and the unused template omitted;
- direct and mutual generic recursion, where each pair is emitted once and the self-call targets its own id, plus unbounded generic recursion that stops with `SHK-R005`;
- `lower_reachable` from `main`;
- static calls on `Int` and `Bool`, through `T: Score`, through a default method and through a blanket impl, all `Callee::Direct` with no declarations emitted;
- `dyn Score` built from `Int` and `Bool` at every coercion site, including a generic `wrap[S: Score]` and `T = dyn Score`, with `Callee::Dyn` kept in the dump, one table per implementing type, and `SHK-R001` inside `Int.score` reached through the object;
- the verifier rejecting a short table and an object call to an implementation;
- type-growing direct and mutual polymorphic recursion, a doubling type and a branching one, each stopped by its ceiling with the same error on every run;
- `make_fn[T](x: T) -> fn() -> T` at `Int` and `Bool` and a closure capturing a bounded `S: Score`, next to `dyn Score` dispatch: one lambda per enclosing instance, a stable dump and the evaluator's values;
- recursion through `dyn` that hits `SHK-R005` with the evaluator's backtrace;
- the verifier rejecting `MakeDyn` of a trait object, a missing or wrong declaration marker, direct calls, closures and environments over a declaration, a table row that is a declaration or has another signature, and open `instance.types`.

`pipeline_fallback::trait_object_overflow_traps_identically_on_core` runs the same `dyn` overflow with `--pipeline core`, `auto` and `legacy`. The JSON and text diagnostics are identical byte for byte, and the route is `core`.
