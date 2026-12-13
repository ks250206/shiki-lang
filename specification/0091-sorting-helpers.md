# 0091 — 並べ替えの補助：二分探索、partition、上位 k 件、降順・複数キー

採用。Issue #129。`Array[T]` と `Iterator[T]` に並べ替えの補助を追加し、`sort_by_key` などのキーにタプルと降順を使えるようにする。既存のメソッドの型と実行時の意味は変えない（Edition 2026 の互換性スナップショットにはメソッドを追加するだけ）。

## 背景

`sorted`、`sort_by`、`sort_by_key`、`dedup`、`unique`、`min_by_key`、`max_by_key` はあったが、整列済みの配列の検索、条件による分割、連続する同じキーのまとめ、上位 k 件の選択には自分でループを書く必要があった。また `sort_by_key` のキーは数値・`Bool`・`Char`・`String` に限られ、「チーム名の昇順、同じチームの中では点数の降順」のような並べ方は `sort_by` で比較関数を書くしかなかった。

## 順序を持つキー

- 順序を持つキーを、数値（整数・固定幅整数・浮動小数点数）、`Bool`、`Char`、`String`、順序を持つキーを要素とするタプル、`std.order.Reverse` で包んだ順序を持つキーと定める。
- タプルは左の要素から順に比べ、最初に異なる要素の順序に従う。`Reverse(x)` は `x` の順序を逆にする。同順位（等しいと見なすかどうか）は変わらない。入れ子（`Reverse(Reverse(x))`、`Reverse((a, b))`、`(a, Reverse((b, c)))`）も同じ規則で比べる。
- 浮動小数点数は従来の `sorted` と同じく `-0.0` を `0.0` の前、NaN を符号やペイロードにかかわらず同順位として全ての数の後に置く。`Reverse` の中では NaN が先頭になる。
- この順序は `sorted()`、`sort_by_key`、`min()`、`max()`、`min_by_key`、`max_by_key`、`to_min_heap(_by_key)`、`to_max_heap(_by_key)` と、下で追加する補助で共通に使う。型検査器は要素またはキーの型が順序を持つキーでなければ `SHK-T001` にする。
- 比較演算子 `<`、`<=`、`>`、`>=` の対象は変えない。タプルや `Reverse` の比較演算子を追加すると、ネイティブの直接変換、WASM、JavaScript の演算子の生成をすべて変えることになり、`==` と異なる同順位（`-0.0` と `0.0`、NaN）を演算子に持ち込むためである。

### Reverse を前置きの型にしない理由

Edition 2026 の互換性スナップショットは前置きの型名と値名の集合を固定している（`types`、`values` は完全一致）。前置きに `Reverse` を足すと、利用者が宣言した `Reverse` が予約名の衝突で拒否されうる。そこで純粋な Shiki の標準モジュール `std.order` に `pub enum Reverse[T] { Reverse(T) }` として置き、`import std.order` の後に `order.Reverse(x)` と書く。リンク後の名前 `std::order::Reverse` は利用者のモジュールの名前と衝突しないので、実行時の比較はこの名前で `Reverse` を識別する。表示は他の列挙型と同じく `Reverse(3)`、取り出しは `match` または `.value()`。

## 追加するメソッド

| メソッド | `Array[T]` | `Iterator[T]` | 結果 |
| --- | --- | --- | --- |
| `binary_search(x)` | あり | なし（`SHK-T001` で `.collect()` を提案） | `Result[Int, Int]` |
| `binary_search_by_key(k, f)` | あり | なし | `Result[Int, Int]` |
| `partition(p)` | あり | あり（1回走査） | `(Array[T], Array[T])` |
| `group_by_key(f)` | あり | あり（1回走査） | `Array[(G, Array[T])]` |
| `top_k(k)`、`bottom_k(k)` | あり | あり（1回走査） | `Array[T]` |
| `top_k_by_key(k, f)`、`bottom_k_by_key(k, f)` | あり | あり（1回走査） | `Array[T]` |

Issue #121 の分け方に従う。添字で要素を読む `binary_search` は配列だけに置く。1回の走査で済み、結果が有限の配列になる操作は両方に置き、イテレータでは `collect` と同じく終端操作として配列を返す。遅延の `group_by_key`（`Iterator[(G, Array[T])]`）は、組の終わりを知るために次の要素を先読みする段階が要り、`rev` や `zip` の上限との組み合わせを決める必要があるので今回は追加しない。

### binary_search

- `Ok(添字)` は見つかった位置、`Err(添字)` は挿入すれば順序が保たれる位置。Rust と同じ形で、`Result` の `match`、`?`、`unwrap_or` などをそのまま使える。
- 重複する値があるときは最も左の位置を返す（下限）。Rust の `binary_search` は重複時の位置を規定しないが、Shiki では全ての実行先で同じ結果にするため下限に固定する。見つからないときの `Err` も同じ下限なので、`match r { Ok(i) => i, Err(i) => i }` は常に「目標以上の最初の位置」になる。
- 探索は `[0, len)` から始め、`mid = lo + (hi - lo) / 2` のキーが目標より小さければ `lo = mid + 1`、そうでなければ `hi = mid` とする。最後に `hi` を動かした比較が同順位なら `Ok`。キー関数は調べた位置でだけ、最大 `ceil(log2(len + 1))` 回、同じ順で呼ぶ。
- 等しさは順序を持つキーの同順位で判定する。したがって `-0.0` と `0.0` は区別し、NaN は NaN と一致する。`sorted()` の結果に対する探索がそのまま意味を持つための選択で、`contains` や `index_of`（`==`）とは異なる。
- 入力が同じ順序で整列していない場合の結果は意味を持たないが、手順が決まっているので全ての実行先で同じ値になる。

### top_k / bottom_k

- `bottom_k` は昇順、`top_k` は降順に最大 `k` 個を返す。同順位は入力順なので、`xs.bottom_k(k) == xs.sorted().take(k)`、`xs.top_k(k) == xs.sort_by_key(fn(x: T) { order.Reverse(x) }).take(k)` が成り立つ（`sorted().reverse()` とは同順位の順が異なる）。
- 実装は大きさ `k` の二分ヒープ。順位を「キー、次に入力順の通し番号」の全順序とし、ヒープの根に保持中で最も悪い要素を置く。新しい要素が根より良いときだけ置き換えるので、時間は O(n log k)、記憶域は O(k)。最後に保持した k 個を順位で並べる。順位に同点がないため、結果はヒープの内部の形によらない。
- キー関数は入力順に各要素で1回だけ呼ぶ。`k = 0` は入力を読まず、キー関数も呼ばずに空の配列を返す。`k` が長さ以上なら全体を並べた結果と同じ。負の `k` は `take` と同じく `SHK-R007`（`invalid top_k count` など）。

### partition / group_by_key

- `partition(p)` は `p` が真になる要素と偽になる要素を、それぞれ入力順の配列にして組で返す。
- `group_by_key(f)` は隣り合う要素のキーを `==` で比べ、等しい間を1つの組にする。キーには組の先頭要素の値を使う。等しさを `==` にしたのは `dedup` と揃えるためで、キーの型は `==` が使える型であればよく、順序は要らない。NaN のキーは自分とも等しくないので毎回新しい組になり、`-0.0` と `0.0` は同じ組になる。全体でまとめたい場合は先に `sort_by_key` で並べる。

## 実行先

- インタープリター、ネイティブの完全ランタイム、WASM、ブラウザーの評価器は `operations.rs` の同じ実装を使う。ネイティブの直接変換はこれらのメソッドを扱わず、完全ランタイムに任せる。
- JavaScript は `runtime.mjs` で同じ手順（同じ中点、同じ順位、同じキー関数の呼び出し順）を実装する。タプルは要素の配列、`Reverse` は逆向きに比べる包みに変換して比較する。二分ヒープも同じ順位で作るので、結果とトラップ（最初に失敗したキー関数の位置）は全ての実行先で一致する。
- 試験は `tests/conformance/sorting-helpers.shiki`（インタープリター、ネイティブ、WASM、JavaScript）、`crates/shiki-interpreter/tests/sorting.rs`、`crates/shiki-cli/tests/backends.rs` の `sorting_helpers_agree_on_every_target`、JavaScript のトラップ位置の比較、`tests/compile-fail/` の2件。
