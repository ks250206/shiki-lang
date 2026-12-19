# ADR 0322 — Trait object supertrait upcasting

Decision for #306. This extends the coercions in ADR 0080 and the supertrait
method lookup in #215. It retains the Core ABI of ADR 0265 and the frozen seed
of ADR 0310.

## Where a conversion is allowed

```shiki
trait Base { fn value(self: Self) -> Int }
trait Sub: Base { fn extra(self: Self) -> Int }

fn forget(x: dyn Sub + Send) -> dyn Base { x }
fn keep(x: dyn Sub + Send) -> dyn Base + Send { x }
fn read(x: dyn Sub) -> Int { x.value() }
```

Given an expected object type, inference walks the declared parents of the
source trait transitively. It visits a common ancestor just once in a diamond.
The target must be reachable, object-safe, and carry a subset of the source's
explicit markers. A value promising both `Send` and `Sync` can keep either,
both, or neither. Concrete implementation properties cannot restore a
promise lost at an earlier coercion. Reversing an edge, crossing to an
unrelated trait, changing a type argument or adding a marker gives SHK-T001.
The existing object-safety check also examines supertraits and reports SHK-T007.

The rule applies at the same expression boundaries as concrete object
construction. These include annotated bindings, arguments, returns and block
tails, record fields, array elements and constructor payloads. For example,
given `d: dyn Sub`, both `let xs: Array[dyn Base] = [d]` and
`let o: Option[dyn Base] = Some(d)` construct new containers. Assigning an
existing `Array[dyn Sub]` or `Option[dyn Sub]` to the corresponding base
container remains an error. Type equality and generic unification stay
invariant.

## Closed trait instances

The frontend specializes local generic trait declarations used as object
types before ordinary resolution. Each head and concrete argument list has
a distinct generated name. Substituting the parameters into the supertraits
and method signatures turns `Sub[Int]: Base[Int]` and `IntSub: Base[Int]`
into edges to the same instance. The `Base[String]` declaration has a
different identity. This translation uses lexer tokens, so comments and
string contents cannot introduce an edge. It covers closed instances in
the declaring source file. Cross-module specialization and open type
parameters in object heads remain outside this translation.

## Dispatch and ownership

The checker records the source type, target type and UTF-8 span of each
conversion. The frontend elaborates each distinct object projection in a
file into a private record containing the source object, implementations
of the target and its ancestors, and a conversion function. The expression
being converted is evaluated once as the argument of that function. The
forwarders call the source object's methods, including the original
concrete implementation's overrides of defaults. The translated program
passes through checking again.

Core assigns slots to the trait's own methods first, followed by parents in
breadth-first declaration order. Each slot remembers its declaring trait
and module so the implementation and parameter types come from the right
declaration. A call on an unconverted child uses that table directly.
A projection creates a target table using the ordinary `MakeDyn` operation
on the forwarding record. No backend assumes that a parent table is a prefix
of the child table. An object for a second parent, a direct implementation
and an upcast from a different concrete type can thus share one array.

Native and JIT use the existing Cranelift indirect calls and reference
counting for the record and its field. WasmGC uses the regular GC record
and function references. JavaScript and WASI use the same slot indices
in their respective Core object representations. The interpreter uses ordinary
method lookup on the record and the value in its field. This design costs
one wrapper per conversion and an extra call per forwarded method. Repeated
upcasts can accumulate wrappers. Marker erasure alone needs no wrapper.

## Bootstrap and host handoff

Stage 2 passes the elaborated text through a virtual compiler-host file.
The embedded driver holds it in memory. An external compiler uses the
per-invocation temporary handoff directory. The host substitutes the text
only when the original source matches exactly, including for interpreter
runs and extended test fixtures. User files remain unchanged. The frozen
checker sees concrete record-to-object conversions and ordinary inherited
calls. There are no special runtime function names or unchecked casts.
An explicitly selected Stage 0 frontend retains its original language.
Generated diagnostics can refer to the elaborated text and instance names.

The CLI tests in `selfhost_dyn_upcast.rs` exercise the same programs through
checking, the interpreter, native, JIT, JavaScript and WasmGC. They cover
both parent tables, transitive calls, overrides, mixed arrays, closed
generic parents, marker changes, invariant containers and host handoff.
