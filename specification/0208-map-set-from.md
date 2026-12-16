# ADR 0208 — 配列から辞書と集合を作る `Map.from`・`Set.from`

採用。対象は構文解析（`Map.from` などを組み込みの静的呼び出しとして読む）、型検査器、インタープリター・ネイティブ・WASM の共通の組み込み（`basics.rs`）、JavaScript。新しい予約語と演算子は追加しない。prelude の `Map`・`Set`・`SortedMap`・`SortedSet` の名前空間に `from` を加える。Issue #257 の「`Map` / `Set` の簡潔な構築構文」に対応する。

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

```text title="実行結果（interpreter・js・native・wasm）"
Map{"apple": 4, "pear": 5}
(Set{"a", "b"}, true)
0
```

## 背景

定数の表や試験のデータを作るには `Map.new().insert("a", 1).insert("b", 2)` とメソッドを連ねるか、`xs.iter().to_sorted_map()` のように反復子を経由する必要があった。後者はキーに `Ord` を要求し、`Hash` だけを実装した構造体をキーにできない。

## 決定

- `Map.from(pairs: Array[(K, V)]) -> Map[K, V]` と `Set.from(items: Array[K]) -> Set[K]` を加える。`SortedMap.from` と `SortedSet.from` も同じで、キーに `Ord` を求める点だけが異なる（`SortedMap.new` と同じ）。
- キーの規則は `Map.new` と同じで、満たさない型は `SHK-T008`。引数が配列でなければ `SHK-T001`、引数の個数の誤りは `SHK-T002`。
- 同じキーが複数あれば、後のものが残る（`insert` を順に呼んだのと同じ）。反復の順は従来どおりキーの昇順である。
- リテラルの構文（`{"a": 1}` など）は加えない（利用者の決定）。ブロックと区別する構文の規則が増え、既存の書式と衝突するためである。
- `Map.from` は新しい値を作るので、`@no_alloc` の関数では従来の組み込みと同じく割り当てとみなす。証明器（`shiki prove`）は `Map.from` を解釈しない。
- `Map` という名前のローカル変数がある場所では、`Map.new` と同じく組み込みとして読まない。

## 互換性

これまで拒否していた呼び出しを受け付けるだけで、既存のプログラムの意味と出力は変わらない。

## 試験

`tests/conformance/map-set-from.shiki`（4 つの実行先で同じ出力）と `crates/shiki-interpreter/tests/standard_traits.rs` の `map_and_set_from_arrays`。
