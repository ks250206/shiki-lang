---
title: Map, Set, Enum Collections, Soa, Deque & BinaryHeap
description: Query ordered maps and sets by key range, preserve FIFO/LIFO order with Deque, store structs in columnar Soa[T] arrays, use EnumSet/EnumMap, and implement Dijkstra with BinaryHeap.
---

Given a sequence of color labels (`"red"`, `"blue"`, `"red"`), suppose we want to count how many times `"red"` appeared and how many distinct colors were seen. Use `Map` to map each key to its count, and `Set` to deduplicate elements.

[Try color counting in the Playground](../../playground/?example=collections)

## Counting Occurrences with `Map` and `Set`

```shiki
fn main() effects { Console } {
  let mut counts: Map[String, Int] = Map.new()
  let mut colors: Set[String] = Set.new()
  for color in ["red", "blue", "red"] {
    let n = match counts.get(color) {
      Some(value) => value,
      None => 0,
    }
    counts = counts.insert(color, n + 1)
    colors = colors.insert(color)
  }
  println(counts.get("red"))
  println(colors.len())

  let mut total = 0
  for i in 1..<6 {
    total += i
  }
  println(total)
}
```

```text title="Output"
Some(2)
2
15
```

1. `Map.new()` and `Set.new()` construct empty collections. Type annotations are written on the left because empty containers have no elements to infer types from.
2. `get` returns `Some(value)` when the key exists and `None` otherwise.
3. `insert` returns an updated value; reassign with `counts = counts.insert(...)` to carry it into the next iteration. Inserting a duplicate element into a `Set` does not increase its length.
4. `1..<6` produces integers from `1` through `5` (half-open); their sum is `15`.

## Building from Arrays

For static lookup tables or test fixtures, build collections directly with `Map.from` (an array of `(K, V)` pairs) or `Set.from` (an array of items). When a key appears more than once, the last value wins ([ADR 0208](https://github.com/ks250206/shiki-lang/blob/main/specification/0208-map-set-from.md)).

```shiki
fn main() effects { Console } {
  let prices = Map.from([("apple", 3), ("pear", 5), ("apple", 4)])
  println(prices)
  let tags = Set.from(["b", "a", "b"])
  println((tags, tags.contains("a")))
  let empty: Map[Int, String] = Map.from([])
  println(empty.len())
}
```

```text title="Output"
Map{"apple": 4, "pear": 5}
(Set{"a", "b"}, true)
0
```

`SortedMap.from` and `SortedSet.from` work identically.

## Persistent Updates (Value Semantics)

```shiki
fn main() effects { Console } {
  let monday = Map.new().insert("book", 3)
  let tuesday = monday.insert("book", 5)
  println(monday.get("book"))
  println(tuesday.remove("book").get("book"))
  println(tuesday.contains_key("book"))
}
```

```text title="Output"
Some(3)
None
true
```

Only `tuesday.remove("book")` is empty; both `monday` and `tuesday` remain unchanged.

| Operation | `Map[K, V]` | `Set[T]` |
| :--- | :--- | :--- |
| Insert / replace | `insert(key, value)` | `insert(item)` |
| Remove | `remove(key)` | `remove(item)` |
| Membership | `contains_key(key)`, `contains_value(value)` | `contains(item)` |
| Size | `len()` | `len()` |
| Iterators | `keys()`, `values()`, `entries()`, `iter()` | `iter()` |
| Lookup with fallback | `get_or(key, default)` | — |
| Transform values | `m[key] = value`, `m[key] += value`, `update(key, f)`, `update_or(key, init, f)`, `upsert(key, default, f)`, `map_values(f)` | — |
| Filter | `filter(f)` (`f(key, value)`) | — |
| Combine two collections | `merge(other)` (`other` wins on duplicate keys) | `union`, `intersection`, `difference`, `symmetric_difference` |
| Set relations | — | `is_subset(other)`, `is_superset(other)`, `is_disjoint(other)` |
| Convert to `Array` | `keys().collect()`, etc. | `to_array()` (ascending order) |

Map keys and set elements can be [fixed-width integers](../../guide/values/) (including `Int`), `Bool`, `Char`, `String`, or tuples of those types. Coordinates such as `Map[(Int, Int), Char]` are ordered lexicographically from left to right. Map values can hold arrays, structs, or any other type.

```shiki
fn main() effects { Console } {
  let stock = Map.new().insert("pen", 3).insert("ink", 0)
  println(stock.get_or("cap", 0))
  println(stock.update("pen", fn(n: Int) { n - 1 }))
  println(stock.upsert("cap", 1, fn(n: Int) { n + 1 }))
  println(stock.merge(Map.new().insert("ink", 5)))
  println(stock.filter(fn(_name: String, n: Int) { n > 0 }))
  println(stock.map_values(fn(n: Int) { n * 100 }))

  let a = Set.new().insert(1).insert(2).insert(3)
  let b = Set.new().insert(3).insert(4)
  println((a.union(b), a.intersection(b)))
  println((a.difference(b), a.symmetric_difference(b)))
  println((a.is_subset(b), a.is_superset(Set.new().insert(2)), a.is_disjoint(b)))
  println(a.to_array())

  let mut visited: Set[(Int, Int)] = Set.new()
  visited = visited.insert((0, 1)).insert((0, 0)).insert((0, 1))
  let cells: Map[(Int, Int), Char] = Map.new().insert((2, 1), '#')
  println((visited, cells.get((2, 1))))
}
```

```text title="Output"
0
Map{"ink": 0, "pen": 2}
Map{"cap": 1, "ink": 0, "pen": 3}
Map{"ink": 5, "pen": 3}
Map{"pen": 3}
Map{"ink": 0, "pen": 300}
(Set{1, 2, 3, 4}, Set{3})
(Set{1, 2}, Set{1, 2, 4})
(false, true, false)
[1, 2, 3]
(Set{(0, 0), (0, 1)}, Some('#'))
```

- `get_or(key, default)` returns `default` when `key` is absent. `update(key, f)` transforms an existing value and returns the map unchanged if absent. `upsert(key, default, f)` inserts `default` without calling `f` when absent, or updates with `f(value)` when present. Use `update_or(key, init, f)` to apply `f` on first insertion too (for example `update_or(w, 0, fn(n) { n + 1 })`).
- Mutable `let mut` map bindings also support index updates `m[key] = value` and `m[key] += 1`; see [Updating fields, elements and Map entries](../../guide/data/#updating-fields-elements-and-map-entries).
- `merge(other)` keeps entries from both maps, taking values from `other` on key collisions. `filter(f)` and `map_values(f)` invoke callbacks in ascending key order.
- Set algebra methods share the same names as `EnumSet`.
- Collect iterators into sets or maps with `to_sorted_set()` and `to_map()`; `collect()` always produces an `Array`.

## Iteration Ranges and Map Entries

`a..<b` excludes `b`, whereas `a..=b` includes `b`. Both are empty when `a > b`, and both produce a lazy `Iterator[Int]`.

```shiki
fn main() effects { Console } {
  println((1..<4).collect())
  println((1..=4).collect())
  for n in (1..=100).filter(fn(x: Int) { x % 2 == 0 }).take(2) {
    println(n)
  }
}
```

```text title="Output"
[1, 2, 3]
[1, 2, 3, 4]
2
4
```

`for` evaluates its iterable once on entry. Iterating directly over a `Map` yields keys; use `.values()` for values, or `.iter()` / `.entries()` for `(key, value)` pairs in ascending key order.

```shiki
fn main() effects { Console } {
  let counts: Map[String, Int] = Map.new()
  let totals = counts.insert("Na", 3).insert("Li", 1)
  for (name, n) in totals.entries() {
    println((name, n))
  }
}
```

```text title="Output"
("Li", 1)
("Na", 3)
```

## Ordered Range Queries (`SortedMap` and `SortedSet`)

`Map` and `Set` always iterate in ascending key order regardless of insertion order. `SortedMap[K, V]` and `SortedSet[K]` are explicit aliases interchangeable with `Map` and `Set`.

```shiki
fn main() effects { Console } {
  let pairs = [(3, "c"), (1, "a"), (2, "old"), (2, "b")]
  let m: SortedMap[Int, String] = pairs.iter().to_sorted_map()
  let s: SortedSet[Int] = m.keys().to_sorted_set()
  println(m.range(1, 3).collect())
  println(s.range_inclusive(1, 3).collect())
  println(m.min())
  println(m.max_key())
}
```

```text title="Output"
[(1, "a"), (2, "b")]
[1, 2, 3]
Some((1, "a"))
Some(3)
```

- `range(lo, hi)` covers `[lo, hi)` and `range_inclusive(lo, hi)` covers `[lo, hi]`. Both are empty when `lo > hi`.
- `min()` and `max()` return `Option[(K, V)]` for maps and `Option[T]` for sets; `min_key()` and `max_key()` return only the key (`None` if empty).
- `to_sorted_map()` keeps the last value for duplicate keys; `to_sorted_set()` deduplicates elements.

## Double-Ended Queues (`Deque[T]`)

`Deque[T]` supports pushing and popping at both ends. `push_front(x)` and `push_back(x)` return the updated deque; `pop_front()` and `pop_back()` return `Some((item, rest))` or `None` when empty. Build from an array with `Deque.from([1, 2, 3])`.

```shiki
fn main() effects { Console } {
  let q = Deque.new().push_back(2).push_front(1).push_back(3)
  let (first, rest) = q.pop_front().unwrap()
  println(first)
  println(rest.iter().collect())
  println(q.iter().collect())
}
```

```text title="Output"
1
[2, 3]
[1, 2, 3]
```

`front()`, `back()`, and `get(i)` inspect elements without removing them (`None` when out of bounds). `iter()` and `for` traverse front to back, and `iterator.to_deque()` collects in iteration order.

## Columnar Struct Storage (`Soa[T]`)

`Soa[T]` stores rows of a concrete struct `T` as one shared `Array` column per field (Struct of Arrays). Rows can be read and updated like an array, while `ps.x` reads the `x` column directly as `Array[F64]` without copying so bulk array operations apply immediately. See the [`Soa` API Reference](../../reference/std/builtin/Soa/) for every constructor and method.

```shiki
struct Particle { x: F64, vx: F64, id: Int }

fn main() effects { Console } {
  let mut ps: Soa[Particle] = Soa.new()
  for i in 0..<3 {
    ps = ps.push(Particle { x: i.to_f64(), vx: 0.5, id: i })
  }
  let before = ps
  ps.x = ps.x.add_scaled(2.0, ps.vx)
  ps[1].id = 10
  println(ps.x)
  println(ps[1])
  println(before.x)
}
```

```text title="Output"
[1, 2, 3]
Particle { id: 10, vx: 0.5, x: 2 }
[0, 1, 2]
```

- Construct from rows with `Soa.from_array(rows)`, reserve capacity with `Soa.with_capacity(n)`, or construct directly from columns with `Soa.from_columns(Particle { x: xs, vx: vs, id: ids })` (mismatched column lengths trap with `SHK-R007`).
- `xs.f = column` replaces only one column while continuing to share all other columns with prior snapshots (mismatched length traps with `SHK-R007`).
- `len()`, `is_empty()`, `get(i)`, `push(row)`, `pop()`, `iter()`, `for`, `to_array()`, and `==` match `Array[T]` semantics.
- `T` must be a concrete non-affine struct. `Soa` is intentionally outside the Edition 2026 prelude, so a user-declared type named `Soa` takes precedence.
- Exchange columns with `std.data.DataFrame` zero-copy via `data.series("x", ps.x)` and `Soa.from_columns(... df.float_values("x")? ...)`. See [ADR 0109](https://github.com/ks250206/shiki-lang/blob/main/specification/0109-soa-layout.md) for full details.

## Priority Queues (`BinaryHeap[T]`)

`BinaryHeap[T]` extracts the highest-priority element first. For shortest-path algorithms such as Dijkstra, use `BinaryHeap.min_by_key`.

| Priority order | Empty heap | From `Iterator[T]` |
| :--- | :--- | :--- |
| Smallest element first | `BinaryHeap.min()` | `to_min_heap()` |
| Largest element first | `BinaryHeap.max()` or `BinaryHeap.new()` | `to_max_heap()` |
| Smallest key first | `BinaryHeap.min_by_key(f)` | `to_min_heap_by_key(f)` |
| Largest key first | `BinaryHeap.max_by_key(f)` | `to_max_heap_by_key(f)` |

`push(x)` returns the updated heap, `peek()` returns `Option[T]`, and `pop()` returns `Option[(T, BinaryHeap[T])]`. Key functions are pure and evaluated once upon insertion; ties preserve insertion order. Comparable key types are numeric types, `Bool`, `Char`, and `String`.

```shiki title="dijkstra.shiki"
struct Visit { vertex: Int, distance: Int }

fn distances(edges: Array[Array[(Int, Int)]], start: Int) -> Array[Int] {
  let mut best = (0..<edges.len()).map(fn(i: Int) { -1 }).collect()
  best[start] = 0
  let mut pending: BinaryHeap[Visit] = BinaryHeap.min_by_key(fn(v: Visit) { v.distance })
  pending = pending.push(Visit { vertex: start, distance: 0 })
  while !pending.is_empty() {
    let (here, rest) = pending.pop().unwrap()
    pending = rest
    if here.distance != best[here.vertex] { continue }
    for (next, cost) in edges[here.vertex] {
      assert cost >= 0
      let candidate = here.distance + cost
      if best[next] < 0 || candidate < best[next] {
        best[next] = candidate
        pending = pending.push(Visit { vertex: next, distance: candidate })
      }
    }
  }
  best
}

fn main() effects { Console } {
  let edges = [[(1, 7), (2, 2)], [(3, 1)], [(1, 2), (3, 9)], [], []]
  println(distances(edges, 0))
}
```

```text title="Output"
[0, 4, 2, 5, -1]
```

## Shortest Paths with `std.graph`

For standard graph algorithms, use `std.graph`: `graph.dijkstra` computes shortest distances and predecessors, and `graph.reconstruct_path` extracts the vertex sequence.

```shiki
import std.graph

fn main() -> Result[Unit, String] effects { Console } {
  let g = graph.from_edges(4, true, [
    graph.Edge { from: 0, to: 1, weight: 7.0 },
    graph.Edge { from: 0, to: 2, weight: 2.0 },
    graph.Edge { from: 2, to: 1, weight: 2.0 },
  ])?
  let paths = graph.dijkstra(g, 0)?
  println(graph.reconstruct_path(paths, 0, 1)?)
  println(graph.reconstruct_path(paths, 0, 3)?)
  Ok(())
}
```

```text title="Output"
Some([0, 2, 1])
None
```

## Enum Collections: `EnumSet[E]` and `EnumMap[E, T]`

For fieldless (unit-variant) enums `E`, Shiki provides bitset-backed `EnumSet[E]` and total, fixed-size `EnumMap[E, T]` (ADR 0110). Both iterate in declaration order, and the type checker rejects non-enum types or enums with payload variants.

```shiki
enum Perm { Read, Write, Exec }

fn main() effects { Console } {
  let rw = EnumSet.from_array([Perm.Write, Perm.Read])
  let full: EnumSet[Perm] = EnumSet.all()
  println(rw.to_array())
  println(full.difference(rw).to_array())

  let mut labels: EnumMap[Perm, String] = EnumMap {
    Read: "r",
    Write: "w",
    Exec: "x",
  }
  labels[Perm.Exec] = "X"
  println(labels[Perm.Read])
  println(labels[Perm.Exec])
}
```

```text title="Output"
[Read, Write]
[Exec]
r
X
```

- Construct `EnumSet[E]` with `empty()`, `all()`, `single(e)`, or `from_array(xs)`. Operations include `insert`, `remove`, `contains`, `union`, `intersection`, `difference`, `symmetric_difference`, `is_subset`, `is_superset`, `len`, `is_empty`, `iter`, and `to_array`. Enums with more than 64 variants automatically use multi-word bitsets.
- Construct `EnumMap[E, T]` with `EnumMap { ... }` (compile-time exhaustiveness and duplicate-key checks), `EnumMap.from_fn(f)`, or `EnumMap.filled(v)`. `m[e]` and `m.get(e)` return `T` directly (never `Option[T]`), and `m.set(e, v)`, `m.with(e, v)`, and `m[e] = v` update with copy-on-write value semantics.
- With `Json.encode` / `Json.decode` and `Toml.encode` / `Toml.decode`, `EnumSet[E]` serializes as an array of variant names and `EnumMap[E, T]` serializes as an object/table requiring every variant key.

## Complexity and Benchmarking

For `n` elements and range size `k` (assuming constant-time key comparison and element cloning):

| Operation | Complexity (Interpreter / Native / Wasm) |
| :--- | :--- |
| `len()`, `is_empty()` on any collection | O(1) |
| `BinaryHeap.peek()`, `Deque.front()` | O(1) |
| `BinaryHeap` push & pop, `Deque.back()`, `Deque.get(i)` | O(log n) |
| `Deque` push & pop | O(log n) on a tree. See below for Native rings. |
| Iterating the first `k` elements of `BinaryHeap` | O(k log n) |
| Materializing a `Deque` iterator array | O(n) |
| `Map` / `Set` lookup, `min`, `max` | O(log n) |
| `Map` / `Set` range query | O(log n + k) |
| `Map` / `Set` `insert` & `remove` | O(log n) unshared; O(n) if copying a shared snapshot or checking deep values |
| Collecting `n` items from an iterator into an ordered collection | O(n log n) |

On Native, a deque built from empty uses a ring buffer. Updates at either end cost amortized O(1) while the ring is uniquely owned. The first update that must preserve the old ring builds a persistent tree in O(n). Further branches from that snapshot share the tree and cost O(log n) each. `Deque.from` builds the tree directly.

Measure queue, map, and set scaling from the repository root:

```sh
python3 scripts/bench_queues.py target/release/shiki --iterations 5
```
