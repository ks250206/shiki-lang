---
title: Map・Set、優先度付きキューと両端キュー
description: 辞書と集合をキー順に検索し、両端キューで順序を保ち、構造体の配列を列ごとに持ち、優先度付きキューでダイクストラ法を実装します。
---

「赤、青、赤」という記録から、赤が何回出たか、何種類の色があるかを調べます。回数はキーに値を対応させる `Map` に、色の種類は重複を取り除く `Set` に記録します。

[Playground で色の集計を試す](../../playground/?example=collections)

## 色ごとの回数を数える

```shiki
fn main() effects { Console } {
  let mut counts: Map[String, Int] = Map.new()
  let mut colors: Set[String] = Set.new()
  for color in ["赤", "青", "赤"] {
    let n = match counts.get(color) {
      Some(value) => value,
      None => 0,
    }
    counts = counts.insert(color, n + 1)
    colors = colors.insert(color)
  }
  println(counts.get("赤"))
  println(colors.len())

  let mut total = 0
  for i in 1..<6 {
    total += i
  }
  println(total)
}
```

```text title="実行結果"
Some(2)
2
15
```

1. `Map.new()` と `Set.new()` で空の辞書と集合を作ります。空のままでは要素の型が分からないので、左辺に型を書いています。
2. `get` はキーがあれば `Some(値)`、なければ `None` を返します。初めて見る色は回数を0から数えます。
3. `insert` は更新した値を返します。`counts = counts.insert(...)` のように代入して次の周回で使います。集合に同じ色を何度追加しても、種類は増えません。
4. `1..<6` は1から5までの整数を順に生成します。合計は15です。

配列に `"緑"` と `"赤"` を1つずつ追加してみましょう。先頭の2行が `Some(3)` と `3` に変わります。

## 配列から作る

決まった表や試験のデータは、`Map.from` に組の配列を、`Set.from` に要素の配列を渡して作れます。同じキーが複数あれば後のものが残ります（[ADR 0208](https://github.com/ks250206/shiki-lang/blob/main/specification/0208-map-set-from.md)）。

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

```text title="実行結果"
Map{"apple": 4, "pear": 5}
(Set{"a", "b"}, true)
0
```

`SortedMap.from` と `SortedSet.from` も同じように使えます。

## 更新前の値を残す

```shiki
fn main() effects { Console } {
  let monday = Map.new().insert("本", 3)
  let tuesday = monday.insert("本", 5)
  println(monday.get("本"))
  println(tuesday.remove("本").get("本"))
  println(tuesday.contains_key("本"))
}
```

```text title="実行結果"
Some(3)
None
true
```

`tuesday.remove("本")` の結果だけが空の辞書です。`monday` と `tuesday` は変化しません。

| 操作 | `Map[K, V]` | `Set[T]` |
| --- | --- | --- |
| 追加・置換 | `insert(key, value)` | `insert(item)` |
| 削除 | `remove(key)` | `remove(item)` |
| 存在の検査 | `contains_key(key)`、値を `==` で探す `contains_value(value)` | `contains(item)` |
| 件数 | `len()` | `len()` |
| イテレータ | `keys()`、`values()`、`entries()`、`iter()` | `iter()` |
| 既定値付きの取得 | `get_or(key, default)` | ― |
| 値を変える | `m[key] = value`、`m[key] += value`、`update(key, f)`、`update_or(key, init, f)`、`upsert(key, default, f)`、`map_values(f)` | ― |
| 絞り込む | `filter(f)`（`f(key, value)`） | ― |
| 2つを合わせる | `merge(other)`（同じキーは `other` の値） | `union`、`intersection`、`difference`、`symmetric_difference` |
| 包含関係 | ― | `is_subset(other)`、`is_superset(other)`、`is_disjoint(other)` |
| 配列にする | `keys().collect()` など | `to_array()`（昇順） |

キーと集合の要素には [固定幅整数](../../guide/values/)（`Int` を含む）、`Bool`、`Char`、`String` と、それらのタプルが使えます。`Map[(Int, Int), Char]` のように座標をキーにでき、タプルは左の要素から順に比べた順序で並びます。`Map` の値には配列や構造体も指定できます。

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

```text title="実行結果"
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

- `get_or(key, default)` はキーがなければ `default` を返します。`update(key, f)` はキーがあるときだけ値を `f(値)` に置き換え、なければ元の辞書をそのまま返します。`upsert(key, default, f)` はキーがなければ `default` を入れ、あれば `f(値)` に置き換えます。キーがないとき `f` は呼びません。初回も `f` を適用するには `update_or(key, init, f)` を使います。件数は `update_or(w, 0, fn(n) { n + 1 })`、組分けは `update_or(k, [], fn(xs) { xs.push(x) })` と書けます。
- `let mut` の変数なら `m[key] = value` や `m[key] += 1` でも更新できます。[Map の要素を書き換える](../../guide/data/)を参照してください。
- `merge(other)` は両方のキーを持ち、同じキーでは `other` の値を残します。`filter(f)` と `map_values(f)` はキーの昇順にコールバックを呼びます。
- 集合の演算は `EnumSet` と同じ名前です。`is_subset(b)` はすべての要素が `b` にあるか、`is_disjoint(b)` は共通の要素がないかを調べます。
- イテレータから集合や辞書を作るには `to_sorted_set()` と `to_map()` を使います。`collect()` は常に配列を返します。

## 繰り返す範囲を選ぶ

`a..<b` は上端の `b` を含まず、`a..=b` は含みます。開始値が終了値より大きければどちらも空です。どちらの範囲も `Iterator[Int]` なので、必要な分だけ取り出せます。

```shiki
fn main() effects { Console } {
  println((1..<4).collect())
  println((1..=4).collect())
  for n in (1..=100).filter(fn(x: Int) { x % 2 == 0 }).take(2) {
    println(n)
  }
}
```

```text title="実行結果"
[1, 2, 3]
[1, 2, 3, 4]
2
4
```

`for` は開始時に走査対象を一度だけ評価します。配列・集合では要素を、辞書ではキーを取り出します。値だけ使う場合は `for v in counts.values()` と書きます。キーと値を同時に使う場合は `iter()` か、同じ結果を返す `entries()` を呼びます。キーの昇順で組を受け取れます。`for (name, n) in totals` と書くと、キーだけを走査することを伝えて `.iter()` を案内する型エラーになります。

```shiki
fn main() effects { Console } {
  let counts: Map[String, Int] = Map.new()
  let totals = counts.insert("Na", 3).insert("Li", 1)
  for (name, n) in totals.entries() {
    println((name, n))
  }
}
```

```text title="実行結果"
("Li", 1)
("Na", 3)
```

ループ変数は本体の中だけで使えます。すべての要素に一致するパターンが必要です。`Option` の配列から `Some` だけを処理する場合は、ループ内で [match](../../guide/match/) を使います。

## キーの範囲で検索する

`Map` と `Set` はキーの昇順で反復します。追加した順番には依存しません。`SortedMap[K, V]` と `SortedSet[K]` は順序があることを明示する別名です。既存の `Map`、`Set` と相互に代入できます。`SortedMap.new()`、`SortedSet.new()` で空の値を作れます。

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

```text title="実行結果"
[(1, "a"), (2, "b")]
[1, 2, 3]
Some((1, "a"))
Some(3)
```

- `range(lo, hi)` は `lo` 以上 `hi` 未満、`range_inclusive(lo, hi)` は両端を含みます。下限が上限を超えれば空です。辞書はキーと値の組、集合は要素を返します。
- `min()` と `max()` は辞書ならキー順で最初・最後の組、集合なら最小・最大の要素を `Option` で返します。辞書のキーだけなら `min_key()` と `max_key()` を使います。空の場合は `None` です。
- 辞書の `iter()` は `entries()` と同じです。`values()` の順序もキーに従います。`to_sorted_map()` は同じキーの最後の値を残し、`to_sorted_set()` は重複を取り除きます。

## 両端キューで順序を保つ

`Deque[T]` は先頭と末尾の両方から要素を出し入れできます。`push_front(x)` と `push_back(x)` は更新後のキューを返します。`pop_front()` と `pop_back()` は取り出した要素と残りのキューを `Some((要素, 残り))` で返し、空なら `None` を返します。配列からは `Deque.from([1, 2, 3])` で作れます。先頭の要素がキューの前になります。

Native では空のキューから作るとリングバッファを使い、単独所有の間は両端の更新が償却 O(1) です。元の値を残して初めて分岐するときに O(n) で永続木を作ります。同じ値からの以後の分岐は木を共有するため、1 回あたり O(log n) です。`Deque.from` は初めから木を作ります。

```shiki
fn main() effects { Console } {
  let q = Deque.new().push_back(2).push_front(1).push_back(3)
  let (first, rest) = q.pop_front().unwrap()
  println(first)
  println(rest.iter().collect())
  println(q.iter().collect())
}
```

```text title="実行結果"
1
[2, 3]
[1, 2, 3]
```

`front()`、`back()`、`get(i)` は要素を取り出さずに参照し、対象の要素がなければ `None` を返します。`iter()` と `for` は先頭から末尾に進みます。`iterator.to_deque()` はその順に並べた両端キューを作ります。

## 構造体の配列を列ごとに持つ

`Soa[T]` は構造体 `T` の行を、フィールドごとの配列（列）に分けて持ちます。行として読み書きでき、`xs.x` で列を `Array[F64]` として取り出せます。列は複製せずに記憶域を共有するので、配列の一括演算をそのまま使えます。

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

```text title="実行結果"
[1, 2, 3]
Particle { id: 10, vx: 0.5, x: 2 }
[0, 1, 2]
```

- `Soa.from_array(rows)` は配列の行から、`Soa.from_columns(Particle { x: xs, vx: vs, id: ids })` は列から作ります。列の長さが異なると実行時エラーです。
- `xs.f = column` は 1 本の列だけを置き換え、他の列は以前の値と共有したままにします。長さが行数と異なると実行時エラーです。
- `len()`、`is_empty()`、`get(i)`、`push(row)`、`pop()`、`iter()`、`for`、`to_array()`、`==` は配列と同じ意味です。
- `T` は構造体に限ります。`Soa` は prelude の型ではないので、同じ名前の型を宣言するとそちらが優先されます。
- `DataFrame` との変換は `data.series("x", ps.x)` と `Soa.from_columns(... df.float_values("x")? ...)` で列のまま行えます。詳しくは [ADR 0109](https://github.com/ks250206/shiki-lang/blob/main/specification/0109-soa-layout.md) を参照してください。

## 優先度付きキューで最短距離を求める

`BinaryHeap[T]` からは優先度が最も高い要素を先に取り出せます。距離が短い頂点から調べるダイクストラ法では `BinaryHeap.min_by_key` を使います。

| 目的 | 空のキュー | `Iterator[T]` から作る |
| --- | --- | --- |
| 最小値を優先 | `BinaryHeap.min()` | `to_min_heap()` |
| 最大値を優先 | `BinaryHeap.max()` または `BinaryHeap.new()` | `to_max_heap()` |
| キーが最小の要素を優先 | `BinaryHeap.min_by_key(f)` | `to_min_heap_by_key(f)` |
| キーが最大の要素を優先 | `BinaryHeap.max_by_key(f)` | `to_max_heap_by_key(f)` |

`push(x)` は更新後のキューを返し、`peek()` は先頭の要素、`pop()` は先頭の要素と残りのキューの組を `Option` で返します。`peek()` と `pop()` は空なら `None` です。`iter()` と `for` の順番は繰り返し `pop()` したときと同じです。キー関数は純粋関数で、追加時に一度だけ評価します。同じキーなら先に追加した要素を優先します。比較できるのは数値、`Bool`、`Char`、`String` です。

次の例では `edges[i]` が頂点 `i` からの辺を表し、各辺は行き先と費用の組です。頂点番号は有効な添字、費用は非負、合計は `Int` の範囲内とします。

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

```text title="実行結果"
[0, 4, 2, 5, -1]
```

頂点 1 までの費用は、直接進むと 7、頂点 2 を経由すると 4 です。より短い経路が見つかったら新しい候補を追加し、古い候補は取り出すときに `continue` で飛ばします。頂点 4 は到達できないため `-1` のままです。頂点数を V、辺数を E とすると、初期化と候補の処理には合計 O(V + E log(E + 1)) の時間がかかります。

## std.graph で経路を取り出す

重み付きグラフを渡して最短経路を求めるには、`graph.dijkstra` で距離と直前の頂点を計算し、`graph.reconstruct_path` で通過する頂点を取り出します。重みは有限かつ非負にします。次の例では、頂点 0 から 1 への直行よりも 2 を経由する方が短く、頂点 3 には到達できません。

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

```text title="実行結果"
Some([0, 2, 1])
None
```

## 列挙型の集合 `EnumSet` と全列挙子マップ `EnumMap`

ペイロードを持たない（ユニット列挙子のみの）列挙型 `E` には、ビットセット表現の集合 `EnumSet[E]` と、全列挙子に必ず値を持つマップ `EnumMap[E, T]` を使えます（ADR 0110）。どちらも宣言順で反復でき、ペイロード付き列挙型や列挙型以外の型は型検査で拒否されます。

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

```text title="実行結果"
[Read, Write]
[Exec]
r
X
```

- `EnumSet[E]` は `empty()`・`all()`・`single(e)`・`from_array(xs)` で構築し、`insert`・`remove`・`contains`・`union`・`intersection`・`difference`・`symmetric_difference`・`is_subset`・`is_superset`・`len`・`is_empty`・`iter`・`to_array` を備えます。64 個を超える列挙子を持つ列挙型も複数語のビットセットで扱えます。
- `EnumMap[E, T]` は `EnumMap { ... }`（コンパイル時に全列挙子の網羅性と重複を検査）・`EnumMap.from_fn(f)`・`EnumMap.filled(v)` で構築します。`m[e]` と `m.get(e)` は `Option[T]` ではなく `T` を直接返し、`m.set(e, v)`・`m.with(e, v)`・`m[e] = v` は値意味論（Copy-on-Write）で更新します。
- `Json.encode`／`Json.decode` および `Toml.encode`／`Toml.decode` では、`EnumSet[E]` は列挙子名の配列、`EnumMap[E, T]` は全列挙子を必須キーとするオブジェクト／テーブルとして往復します。

## 計算量と測定方法

以下はコレクションの操作ごとの計算量です。要素数を n、範囲に含まれる件数を k とします。キーの計算・比較と要素の複製にかかる時間は一定と仮定しています。

| 操作 | インタープリタ・ネイティブ・Wasm での計算量 |
| --- | --- |
| 各コレクションの `len()`、`is_empty()` | O(1) |
| ヒープの `peek()`、両端キューの `front()` | O(1) |
| ヒープと両端キューへの追加・取り出し、両端キューの `back()` と `get(i)` | O(log n) |
| ヒープの先頭から k 件を反復 | O(k log n) |
| 両端キューの反復用配列を作る | O(n) |
| 辞書と集合の検索・最小・最大 | O(log n) |
| 辞書と集合の範囲検索 | O(log n + k)、該当する k 件を保持 |
| 辞書と集合の `insert` と `remove` | 更新前の値を共有すると O(n)。辞書は値の深さの検査にも O(n) |
| イテレータから n 件を変換 | O(n log n) |

ヒープと両端キューは平衡二分木の変更した経路だけを複製し、残りを以前の値と共有します。どちらもタスク内で使い、別タスクに渡す場合は送信可能な要素を `iter().collect()` で配列にしてください。JavaScript では辞書と集合に組み込みの `Map` と `Set` を使います。`let mut` の変数を `m = m.insert(k, v)` のように更新すると、ほかに参照がなければ複製せずに上書きします（別名やスナップショットがあると初回だけ O(n) で複製します）。キー順の反復・範囲検索・最小・最大の取得時はソートに O(n log n) かかります。

リポジトリのルートで次のコマンドを実行すると、キューの追加と取り出し、辞書と集合の構築と 1 件ずつの範囲検索を測定できます。各ケースで n を倍にし、実行時間の中央値、前のサイズに対する比、中央値を n log₂ n で割った値を比較します。

```sh
python3 scripts/bench_queues.py target/release/shiki --iterations 5
```
