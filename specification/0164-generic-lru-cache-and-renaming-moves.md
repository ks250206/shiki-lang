# ADR 0164 — LRU キャッシュのキーを総称にし、容量の上限をなくす

採用。対象は `std.collections` の `LruCache`、構造体の検査付き構築子（`S@try_from`）の型の制約、一意性の推論（[ADR 0105](0105-uniqueness-inference.md)）。新しい構文、予約語、演算子、prelude の名前は追加しない。`lru_cache` と `LruCache` の型引数が 1 個から 2 個に変わる。

```shiki
import std.collections as col

fn main() effects { Console } {
  let mut cache = col.lru_cache[(Int, Char), String](2).unwrap()
  cache = cache.put((1, 'a'), "one")
  cache = cache.put((2, 'b'), "two")
  let (hit, touched) = cache.get((1, 'a'))
  cache = touched.put((3, 'c'), "three")
  println((hit, cache.len(), cache.get((2, 'b')).0))
}
```

```text title="実行結果"
(Some("one"), 2, None)
```

## 背景

issue #220 は、`collections.lru_cache` の容量が 4,096 までで、キーが `String` に限られることを挙げた。[ADR 0144](0144-std-module-limits-time-url-yaml.md) はこの 2 点を意図的に据え置いた。値の型 `V` が総称なので内部の `Map` が単純なデータ（ADR 0105 の `plain_data`）だと示せず、`put` のたびに容量分を複製していた。上限を上げると操作全体が容量の 2 乗に比例する。キーを総称にするには `Map` のキーの制約（`Hash`）が要った。

その後、構造体の型引数に制約を書けるようになった（`struct S[K: Hash, V]`、[ADR 0119](0119-associated-functions-and-traits.md)）。残る問題は複製である。`self` の内部の `Map` を書き換える前に、`self` が型引数を含む値として生き残るため、書き換えがその場で行われなかった。

## 決定

- **総称のキー**: `pub struct LruCache[K: Hash, V]`、`pub fn lru_cache[K: Hash, V](capacity: Int) -> Result[LruCache[K, V], String]`。`get`・`put`・`remove`・`len`・`capacity` などの名前と意味は変えない。`String` 以外のキー（整数、タプル、`Hash` を導出した構造体など）を文字列に変換せずに使える。
- **容量**: 上限をなくす。1 未満は従来どおり `Err("lru_cache capacity must be at least 1")`。メモリは使った分だけ確保する。
- **計算量**: `get`・`put`・`remove` は償却 O(1)（`Map` の操作に比例）。最近使った順は通し番号から鍵への `Map` で持ち、最も古いものを `min_key` で取る。
- **検査付き構築子の制約**: パーサーが生成する `S@try_from` に構造体の型引数の制約を付ける。`struct S[K: Hash, V] { ..., invariant ... }` の `try_from` は、リテラルを作るために `K: Hash` を必要とする。
- **名前の付け替えによる移動**: 変数 `x` を宣言したブロック（引数なら関数本体）の中で、`let y = x` または値のすべての部分を束縛する分解 `let S { a, b } = x`（`..` も `_` もない構造体のパターン、タプル、`@` を含む）の初期化子が `x` の最後の使用なら、型によらず値を新しい名前に移す。新しい名前は `x` が生きていたはずの範囲と同じブロックで生きるので、早く解放される値はなく、移動は観測できない。従来は、型引数を含む値の最後の使用を移動にしなかった（ADR 0105 の `plain_data`）。ただし `let mut y = x` では、`y` への代入がブロックの終わりより前に値を解放しうるので、型引数をデータとみなした `plain_data` の値（`let mut items = items` の `Map[K, V]` など）に限って移し、資源・クロージャ・反復子・タスクを含む値（`FileWriter` など）は移さない。この規則は代入の初期化子が変数そのものの場合に限る。関数の引数や式の一部としての読み取りは従来どおり。

`LruCache` の各操作は `let LruCache { cap, items, order, next_seq } = self` で `self` を分解してから内部の `Map` を書き換える。分解が `self` の最後の使用なので、`items` と `order` は共有されず、`items = items.insert(...)` がその場で書き換わる。

## 計測

20,000 回の `put`（容量 20,000）は、変更前のインタープリターで 64 秒（容量に比例する複製）、変更後はインタープリター 1.4 秒、ネイティブ 3.3 秒、WASM 4 秒。`crates/shiki-interpreter/tests/uniqueness.rs` の `renaming_a_generic_value_moves_it` は、型引数を持つ構造体を分解して書き換える 30,000 回の操作が 20 秒以内に終わり、複製が分解より後の行でしか起きないことを確かめる。

## issue #220 のほかの項目

main（b9f5ee8）で、issue #220 のほかの項目が直っていることをインタープリターとネイティブで確かめた。90 KB の入力に対する 30,000 件の正規表現の一致、`replace_all_expand` の `$1`、`replace_all_with` の関数、`std.time` の `format_with` の strftime 形式、`9999-12-30T21:59:59Z` の解析、URL の userinfo とドットセグメントの除去、`file:///` と `mailto:`、`union_find(1048576)` と `bit_set(1048576)`、`std.numpy` の 100,000 要素はいずれも期待どおりだった。正規表現と CSV は [ADR 0134](0134-std-unicode-numeric-and-format-fixes.md)、YAML と `std.data` は ADR 0144 の試験が扱う。

## 影響

- **互換性**: `lru_cache[V](n)` と `LruCache[V]` は `lru_cache[String, V](n)` と `LruCache[String, V]` に書き換える必要がある（型引数が 1 個のままだと `SHK-T002`）。型注釈から型引数を推論できる場合は省略できる。容量 4,097 以上は `Err` から `Ok` に変わる。
- **一意性**: 名前の付け替えによる移動は、総称の値を分解してから書き換えるコード全般で複製を減らす。出力は変わらない。
- **JavaScript**: JavaScript の所有権の追跡（`OWNED`）は構造体のフィールドを通った値を共有扱いにするため、`put` が内部の `Map` を複製し、20,000 回の `put` に 19.6 秒かかる（容量の 2 乗に比例）。標準ライブラリではなくバックエンドの課題として残す。
- **試験**: `tests/conformance/lru-generic.shiki`（4 ターゲット）、`stdlib_tier2.rs`（4,097 の容量、タプルのキー）、`stdlib_perf_regression.rs`、`stdlib_deep_perf_regression.rs`。
