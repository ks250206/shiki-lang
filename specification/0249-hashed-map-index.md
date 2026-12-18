# 0249 — Hash-Indexed `Map` with Lazily Cached Key Order and Zero-`Vec` Builtin Calls

- **Status:** Accepted
- **Date:** 2026-12-18
- **Tracks:** [#437](https://github.com/ks250206/shiki-lang/issues/437)

## Context

`Map[K, V]` has deterministic ascending iteration order by `Key::cmp` as part of Shiki's language semantics across all targets (interpreter, native AOT, WebAssembly, and JavaScript). Previously, `Value::Map` was backed directly by `Arc<BTreeMap<Key, Value>>`, and `Key::String` held an owned `String` rather than sharing the `shiki_syntax::Text` value. In addition, every built-in method call in native codegen and the interpreter allocated a `Vec<Value>` for its arguments.

Profiling map- and string-heavy workloads (`k-nucleotide`, `1BRC`) showed three dominant overheads:
1. B-tree search and node maintenance accounted for ~27% of execution time on `k-nucleotide`.
2. `Key::String(String)` copied the key's bytes on every lookup (`get`, `get_or`, `contains_key`) and update (`insert`, `remove`, `update`, `upsert`), even though `Literal::String` already stores reference-counted `Text`.
3. Passing arguments to built-in methods via `Vec<Value>` caused a heap allocation and free on every method call, even for 0–3 argument methods.

## Decision

1. **Hash-indexed `ValueMap` with a lazily initialized, incrementally maintained ordered key index.**
   - Replace `Value::Map(Arc<BTreeMap<Key, Value>>, usize)` with `Value::Map(Arc<ValueMap>, usize)`.
   - `ValueMap` stores entries in `HashMap<Key, Value, FastBuildHasher>` using three per-process random 64-bit secrets from `RandomState` and a 128-bit folded multiply per word (`fold_mul`), providing fast hashing with full 64-bit avalanche (including SwissTable's top 7-bit H2 control tag) and stronger collision resistance than unkeyed/single-seed FxHash.
   - `ValueMap` holds `order: OnceLock<BTreeSet<Key>>`.
   - Lookups (`get`, `get_or`, `contains_key`), single-entry updates (`insert`, `remove`, `update`, `upsert`), `counts`, `len`, `is_empty`, `contains_value`, `merge`, and equality (`PartialEq`) operate directly on the hash table in O(1) average (or O(n) for full-map equality/scan) without touching `order` when it is uninitialized.
   - Hash-only workloads (`k-nucleotide`, `1BRC`, `counts`, `Map.from`) never allocate the `BTreeSet`.
   - Once an ordered query (`min`, `max`, `min_key`, `max_key`, `range`, `range_inclusive`, `iter`, `keys`, `values`, `entries`, `Display`, `filter`, `map_values`, codecs) runs, `order` is initialized once from the current keys in O(n log n). Subsequent key insertions and removals update `order` incrementally in O(log n) while value-only overwrites remain O(1), preserving O(log n + k) behavior for priority-queue (`min_key`/`remove`/`insert`) and `range`/`keys().take(k)` patterns on `Map` / `SortedMap`.
   - Implement `Hash` for `Key` and `hooks::Data` consistent with `Eq` and `hooks::structural` (canonicalizing floating-point NaNs to match `cmp_f64` and hashing structural fields in canonical order with stack-growth protection).
2. **Share `Text` in `Key::String`.**
   - Change `Key::String(String)` to `Key::String(shiki_syntax::Text)`.
   - `Key::into_key`, `Key::from_value`, and `Key::value` move or reference-count-bump the underlying `Text` with zero string buffer allocation.
3. **Inline small-string storage for `Text` (22 bytes).**
   - Store strings up to 22 UTF-8 bytes inline inside `shiki_syntax::Text` (`enum TextRepr { Inline { len: u8, buf: [u8; 22] }, Shared(Arc<TextStorage>) }`, 24 bytes total, keeping `Literal <= 40` bytes and `Value <= 48` bytes).
   - `Text::from(&str)`, `Text::from(char)`, `Text::clone`, `Text::as_bytes`, `Text::len`, `Text::eq`, `Text::cmp`, and `Text::hash` operate directly on inline bytes with zero heap allocation and zero atomic refcount traffic; strings longer than 22 bytes share `Arc<TextStorage>` with copy-on-write mutation and cached char counts/cursors as before.
4. **Zero-`Vec` small-arity built-in method dispatch and borrowed fast paths.**
   - Refactor `Operations::builtin` to delegate to `Operations::builtin_slice(&mut self, base, op, args: &mut [Value], span)`.
   - Export `builtin0`, `builtin1`, `builtin2`, and `builtin3` from the compiled runtime (`compiled.rs.in`) and emit them from `backend.rs` for 0–3 argument built-in method calls; pass stack-allocated slices (`&[...]`) to `static_builtin` and `String` local methods.
   - Add direct compiled runtime helpers (`map_get`, `map_get_or`, `map_contains_key`, `substring_unwrap`) so read-only `Map` lookups borrow the local map without cloning its `Arc`, and `s.substring(a, b).unwrap()` avoids allocating a transient `Some(Arc<[Value]>)`.
   - In the reference interpreter (`eval.rs`), evaluate 0–3 argument method calls into fixed-size stack arrays before dispatching to `method_slice` / `string_method`.

## Consequences

- **Semantics preserved:** Iteration order, `range`/`range_inclusive`, `min`/`max`, `Display`, `==`, `Hash`, copy-on-write snapshot isolation (`Arc::make_mut`), and cross-target conformance output remain identical.
- **Performance:** Lookup and insert/update complexity drops from O(log n) to O(1) average; `get`/`contains_key`/`insert` on `Map[String, V]` perform zero string allocations; 0–3 arg built-in calls perform zero `Vec` allocations.
- **Small maps & memory trade-offs:** Empty `ValueMap` allocates zero heap memory; small maps (1–7 entries) allocate a small hash table instead of an 11-entry B-tree node and never allocate `BTreeSet<Key>` unless an ordered query runs. Once an ordered query initializes `order`, keys are stored in both `HashMap` and `BTreeSet` (inline `Text` and `Arc`-shared strings keep key duplication bounded; `Clone` preserves an initialized `BTreeSet` so shared-snapshot workloads do not re-sort).
- **Hash-flooding & lazy text notes:** `FastHasher` uses three per-process random secrets with 128-bit folded multiplication, which defends against static collision tables while remaining significantly faster than cryptographic hashing; untrusted workloads requiring strict worst-case O(log n) guarantees against adaptive timing adversaries would require a keyed PRF such as SipHash. Hashing a key containing a lazy `std.exact` `Text` (ADR 0245) renders and caches its canonical decimal text once.
- **Wasm compatibility:** Uses only `std::collections::{BTreeSet, HashMap}`, `std::collections::hash_map::RandomState`, and `std::sync::OnceLock` with no new crate dependencies.

## Alternatives Considered

- **Maintaining a B-tree alongside the hash table:** Doubles per-insert cost and memory footprint, hurting both small maps and write-heavy workloads like `1BRC` and `k-nucleotide`.
- **Changing `Map` iteration order to insertion or unspecified order:** Breaks deterministic cross-target semantics and existing tests/programs relying on ascending `Map` key order.
