# 0268 — Arrays, Strings and Views in Core IR

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#467](https://github.com/ks250206/shiki-lang/issues/467), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 1c)
- **Builds on:** [ADR 0252](0252-local-borrows-and-zero-copy-views.md), [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0260](0260-checked-to-hir-and-core-basic-lowering.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0263](0263-executing-verified-core-ir-on-phase0-vm.md), [ADR 0264](0264-selfhost-core-ir-dump-and-verifier.md)

## Context

After ADR 0263, Core IR runs on the Phase 0 VM for Unit, Int and Bool only. `Array`, `Length`, `Index` and `View` existed in Core but nothing lowered to them or ran them. Phase 1c of #455 asks Core to represent logical reads and writes of arrays and strings, copying on a shared update, and the lifetime of views (`Slice[T]`, `StrView`, ADR 0252). The results must equal the evaluator's: updates after an alias, UTF-8 boundaries, out-of-bounds diagnostics, and lifetime violations. Design row 5 of #455 also applies here. `uniqueness.rs` infers last uses, but a last use does not prove that a value is unshared, so Core must keep the two apart and copy whenever storage is shared.

## Decision

1. **Values stay immutable in Core.** An update defines a logically new array. Core has no pointers, reference counts or in-place stores. An alias taken earlier, including a view, keeps the old elements. New Core operations (`ir/core.rs`, dumped by `ir/dump.rs`):

   | Op | Dump | Types | Behavior |
   | --- | --- | --- | --- |
   | `Text(s)` | `text "…"` | `String` | total |
   | `ByteLength(x)` | `byte_length vX` | `String`/`StrView` → `Int` | total |
   | `Update { source, index, value }` | `update vA, vI, vX` | `Array[T]`, `Int`, `T` → `Array[T]` | trap (`SHK-R007`) |
   | `Push(a, x)` | `push vA, vX` | `Array[T]`, `T` → `Array[T]` | resource (`SHK-R005`) |
   | `Concat(a, b)` | `concat vA, vB` | `String`, `String` → `String` | resource |
   | `Own(v)` | `own vV` | `Slice[T]` → `Array[T]`, `StrView` → `String` | resource |

   `Length` counts elements or chars (Unicode scalar values), as `len()` does. `View` takes char or element positions, as `view(lo, hi)` does. Views are read-only, so `Update` and `Push` reject a `Slice` source (`ShapeMismatch(array, …)`). The dump header stays `shiki-core v1`. The grammar only gained words, and the self-hosted reader (`compiler/ir.shiki`) reads them all.

2. **Checked → HIR** (`ir/lower.rs`, helpers in `ir/seq.rs`). Types now include `String`, `StrView`, `Array[T]` and `Slice[T]` of the supported types. HIR adds `Text`, `Array`, `Seq(SeqOp, operands)` and `StatementKind::Assign`. The following lower:
   - string and array literals, `xs[i]` on arrays and slices
   - `len`, `byte_len`, `as_slice`, `as_view`, `view(lo, hi)`, `push`, `to_array` (slice) and `to_string` (view)
   - `+` on strings
   - `let mut`, `let local`, `local` parameters
   - `x = v`, `x += v`, `a[i] = v`, `a[i][j] += v`

   An element assignment becomes `Assign(a, Update(a, i, v))`, nested from the innermost index outwards. Each index is evaluated once, into a temporary unless it is a literal or a variable. Each index is checked by an `Index` of its container, left to right, before the value is evaluated, as `Evaluator::assign` does. An overflow in `+=` is reported at the target's name, as on the evaluator. A value or index that itself assigns a variable is rejected (`assignment inside an assignment`): the evaluator reads the target again after the value.

   `Param.local` and `Local.local` keep the source's `local`. Each expression's `origins` is the sorted set of `local` bindings it may borrow from: a read of a `local` binding, what a non-`local` binding was assigned, and the union over the parts of a view, an index, an `if` or a block. A type that cannot hold a borrow (`Int`, `Bool`, `String` and arrays of them) has none, and neither does a call's result.

3. **HIR → Core** (`ir/lower/cfg.rs`). An `Assign` rebinds the local to the new SSA value. After an `if`, every binding from before the `if` that either arm assigned becomes a block parameter of the join, after the `if`'s value, in `LocalId` order, so Core stays pure SSA. An instruction that can trap takes the span of the part that fails: the index for `xs[i]` and element assignments (`SHK-R007 index 3 out of bounds for length 3`), and the whole call for `view` (`SHK-R007 view 1..<9 out of bounds for length 5`). `as_slice()` and `as_view()` lower to `view x, 0, length x`.

4. **Lifetimes.** `check/local.rs` stays the authority: an escaping `local` view fails with `SHK-T016` before any pipeline is chosen, so `--pipeline core` and `--pipeline legacy` report the same diagnostic. The verifier re-checks the part Core can see (`seq::local_escapes`, new `ViolationKind::LocalEscape`). A value may borrow from a `local` parameter in three cases: it is one; its type can hold a borrow and it is computed from a borrowing operand; or it is a block parameter that receives one. Returning such a value is rejected, and so is passing it to a parameter that is not `local`, to a function value, to a dynamic method or to an operation. Reading through it (`Length`, `Index` of an `Int`) and copying it (`Own`) leave the borrow behind. The check runs only on functions without any other violation. Whether a type can hold a borrow comes from a per-ADT summary (`seq::Borrows`, `borrow_summary` in `verify.shiki`) built once per program: the least fixed point over the ADT reference graph, linear in the declarations. A walk that only cut cycles on its recursion stack revisited shared declarations, so a DAG of 2-field records `A0`..`A32` took `2^32` steps per query; the summary takes one visit per field. A type argument counts on its own, wherever it is used, as before.

5. **Phase 0 VM** (`eval/numeric/core_ir.rs`). Unit, Int and Bool keep the word register of their SSA index. Strings, arrays and views live in the value register with the same index, as the evaluator's `Value`s, so printed forms, traps and depth limits are the evaluator's. String constants are part of the frame's initial value image. Every sequence instruction is a single new VM instruction `Op::CoreSeq(k)` into a table, and `Concat` reuses `StrAdd`. Execution reuses `Value::at`, `Value::replace_item`, `Value::grow_in_place`, `views::method` and `Value::array`, with no second interpreter. An `Update` or `Push` takes its source out of the register only at the source's last use: the instruction uses it once, no later instruction or exit of the block uses it, and backward liveness over the whole CFG (loops included) says it is not live out of the block. No later code on any path reads the register before it is defined again, so moving it cannot be observed. The bounds check of `a[i] = v` reads `a` before the `Update`, so a plain use count of one would make every element assignment copy; the last-use check lets it reuse unshared storage in place, including in an `if` arm whose other arm still reads `a`. `Arc::make_mut` then reuses the storage when nothing else holds it and copies it when an alias or a view does. This is how "last use" and "unique owner" stay separate. Block arguments of value type are copied with `CopyV`, and call arguments are cloned. `Executable::call_shown` returns a result the way `println` prints it.

6. **Self-hosting** (ADR 0264). `compiler/ir.shiki`, `dump.shiki` and `verify.shiki` read, print and check the new operations and `LocalEscape` with the same rules and order. The corpus adds `sequences_lowered_from_source` (accepted), `local_views_must_not_escape`, `sequence_operand_types`, `borrow_summary_dag_of_ints` (accepted), `borrow_summary_dag_of_views` and `local_views_escape_through_aggregates` (an array, a record, a variant, a closure environment and a join). `every_op_open_block` now prints every new operation.

## Consequences

- Programs without effects that use arrays, strings and views now run on `--pipeline core` and `auto`. Programs that print still fall back with `core_unsupported` (`Console`).
- Loops are still outside Core, so a mutable binding is joined only after an `if`. A loop will add the same parameters on its header.
- Field places, `Char`, `StrView[i]`, range indices, `==` on sequences, and the search and split methods of views are still unsupported. Each one is rejected with its span before anything runs.
- The VM can take a single-use source out of its register. This is only a cost: semantically every update copies on share.

## Verification

```sh
cargo test -p shiki-interpreter --test ir_seq --test ir_vm --test ir_lower --test ir_verify_dump
cargo test -p shiki-cli --test selfhost_ir
cargo test -p shiki-cli --test suite local_views
./target/debug/shiki test compiler
# Reproduce by hand:
cat > /tmp/v.shiki <<'X'
fn main() {
  let mut a = [1, 2, 3]
  let b = a
  a[0] = 9
  let r = b.view(0, 2).len() + "🍎式ABC".view(1, 9).byte_len()
}
X
SHIKI_PIPELINE_TRACE=trace.jsonl target/debug/shiki run /tmp/v.shiki --pipeline core --format=json
target/debug/shiki run /tmp/v.shiki --pipeline legacy --format=json   # same SHK-R007
target/debug/shiki build /tmp/v.shiki --target core-ir
```

`tests/ir_seq.rs` compares the Core path with the evaluator:
- updates after aliases, including nested rows, earlier slices and string views, and bindings joined after an `if`
- out-of-bounds reads, writes, compound writes and views, with the code, message, span and backtrace
- index-before-value order
- every char boundary `0..=byte_len + 1` of `"🍎式ABC"`, `"e\u{301}"`, `"👩‍💻"` and `""` for `view`, `len`, `byte_len` and `to_string`
- `local` parameters and join-point views on the Core path
- `SHK-T016` for escaping views, and `LocalEscape` on hand-built Core

`suite local_views::core_pipeline_matches_legacy_on_views_and_lifetimes` checks the same at the command line: the trap is recorded as route `core`.

## Combination with ADR 0265 and ADR 0267

Monomorphization and closure conversion run before this lowering, so a generic instance sees closed sequence types and a lambda may capture an array, a string or a view. The VM keeps one calling convention for all three: call arguments, results, block arguments and closure environment fields are each a word register (Unit, Int, Bool, environments, function values, and a trait object's two words) or a value register (strings, arrays, views). A trait object of a sequence (`make_dyn` of a value-register value) is `Unsupported` before execution, and so is an array element that is not Int, Bool or a sequence. A closure may capture a `let mut` binding: its environment copies the value when the closure is made, as the evaluator's does, so a later assignment is not seen on either path. Assigning a captured binding inside the closure is not lowered (`assignment to a captured binding`).
