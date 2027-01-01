# 0115 — コレクションと数値の追加 API

採用。対象は標準メソッドの型（`prelude`）、型検査器（静的組み込み、比較演算子、複合代入、キーの型、コールバックのエフェクト）、インタープリター・native・wasm が共有する実行時（`operations.rs`、`basics.rs`）、JavaScript バックエンド（`runtime.mjs`、`basics.mjs`、`lower.rs`）、[Edition 2026 の表](edition-2026.json)。

## 背景

他の言語から移る利用者が最初に探す API が欠けていた。配列の位置指定の更新、集合演算、辞書の既定値付き取得、イテレータの `scan` や `cycle`、浮動小数点数の定数、整数の Euclid 除算や基数変換、`panic` に当たる停止、`String` の `+=`、タプルのキーと比較がない。`for_each` や `fold` にも `Console` を使うコールバックを渡せなかった。

## 決定

### 配列

- 更新するメソッドは、ほかの更新（`push`、`insert`）と同じく新しい配列を返す。`xs = xs.insert(i, x)` の形で受け手が一意に所有されていれば、[ADR 0105](0105-uniqueness-inference.md) に従ってその場で更新する。`insert`、`remove_at`、`swap` は js バックエンドの `let mut` 局所変数でもその場で更新し、`remove_at` と `swap` は一意性解析の更新に加える。native の `self_mutate` には加えない（従来の汎用経路で同じ結果になる）。
- `insert(i, x)` は `0 <= i <= len`、`remove_at(i)` と `swap(i, j)` は `0 <= i < len`。範囲外は `xs[i]` と同じく `SHK-R007`「index i out of bounds for length n」。名前は、キーで削除する `Map.remove(key)` と区別して `remove_at` とする。取り除いた値は返さない。必要なら先に `xs[i]` を読む。
- `pop()` は `Option[(T, Array[T])]`。`Deque.pop_back`、`BinaryHeap.pop`、`Soa.pop` と同じ形で、末尾の値と残りを1回で受け取れる。`last()` と `take(len - 1)` に分ける案は、空配列の扱いを2か所に書かせるので採らない。
- `split_at(i)` は `0 <= i <= len` で `(先頭 i 個, 残り)`。範囲外は `SHK-R007`。`rotate_left(n)` と `rotate_right(n)` は `Int.rotate_left` と同じく長さで割った非負の剰余で回し、すべての `n` を受け付ける。空配列はそのまま。
- `fill(x)` は同じ長さですべて `x`、`is_sorted()` は `sorted()` と同じ順序（利用者の `Ord` を含む）で隣り合う要素が降順になっていないか、`flatten()` は `Array[Array[T]]` を1段つなぐ。
- `Array.filled(n, x)` と `Array.from_fn(n, f)` は長さ `0..=1048576` を受け付け、範囲外は `SHK-R007`「invalid array length: expected 0..=1048576」。`from_fn` は `f(0)` から順に呼ぶ。
- `Array.with_capacity(n)`（issue #1124）は空の配列を返す。`n` は `Array.filled` と同じ範囲（[ADR 0221](0221-larger-standard-library-limits.md)の `0..=16777216`）で、範囲外は同じ `SHK-R007`。容量は観測できないヒントで、値は `[]` と等しい。インタプリタは最初の `push` で容量を確保する（1,048,576 要素まで）。Native は `n` 要素の領域を 1 回で確保する（issue #1258）。JS と Wasm は `n` を検証して空の配列を返す。
- `String.with_capacity(n)`（issue #1258）は空の文字列を返す。`n` は UTF-8 のバイト数で、範囲は `0..=16777216`、範囲外は `SHK-R007`。容量は観測できないヒントで、値は `""` と等しい。Native だけが領域を確保し、ほかのターゲットは `n` を検証して `""` を返す。
- `s.push_char(c)`（issue #1258）は `s + c.to_string()` と同じ値を返す。Native は、`s` をほかの値が参照せず領域に余りがあれば、その場に書き足す。
- Native の確保は `sequence.c` の非公開のカーネルで行い、Runtime ABI に関数を加えない。メモリが足りなければヒントを無視し、失敗にはしない。レコードなど最初の要素まで表現が決まらない配列は、最初の `push` が同じ領域の要素幅を決める。

### イテレータ

- `scan(init, f)` は累積値を順に流す遅延アダプタで、`init` 自体は出さない。
- `cycle()` は入力を繰り返し走査する遅延アダプタ。直前の1周が1要素も出さなければ終わるので、空入力は空になる。終わらない列なので `take` などで止める。`collect`、`count`、`rev` などを直接呼ぶと終わらない（ジェネレータの無限列と同じ扱い）。
- `flatten()` は `Iterator[Array[T]]` と `Iterator[Iterator[T]]` を1段つなぐ。`unzip()` は組の列を `(Array[A], Array[B])` に、`collect_string()` は `Char` または `String` の列を `String` にする。
- `min_by(cmp)` と `max_by(cmp)` は `sort_by` と同じく負・0・正を返す比較関数を使い、同順位なら最初の要素を返す。`for_each(f)` は各要素で `f` を呼ぶ。
- `inspect(f)` は採らない。遅延アダプタのコールバックは純粋でなければならない（下記）ので、純粋な `inspect` は意味を持たない。

### 型に応じた `collect` は採らない

`let s: Set[Int] = it.collect()` のように代入先の型で集め先を変える案は採らない。`collect()` の結果型が文脈で変わると、型推論とすべてのバックエンドの実装に推論結果を運ぶ仕組みが必要になる。集合と辞書には既存の `to_sorted_set()` と `to_sorted_map()` を使い、文字列には `collect_string()` を加える。

### 集合と辞書

- `Set` に `EnumSet` と同じ名前の `union`、`intersection`、`difference`、`symmetric_difference`、`is_subset`、`is_superset`、`to_array` と、`is_disjoint` を加える。
- `Map.get_or(k, default)`、`update(k, f)`（キーがなければ元の辞書）、`upsert(k, default, f)`（なければ `default` を入れ、あれば `f(値)`）、`merge(other)`（同じキーは `other` を残す）、`filter(f)`（`f(key, value)`）、`map_values(f)`。コールバックはキーの昇順に呼ぶ。
- キーと要素の型に、キーになれる型を要素とする空でないタプルを加える（`Map[(Int, Int), V]`）。js バックエンドはタプルのキーを構造で正規化する（名前付き型のキーと同じ仕組み）。

### 順序と比較

- 順序を持つキー（[ADR 0091](0091-sorting-helpers.md)）に、順序を持つキーを要素とする配列と `Option` を加える。配列は辞書式で短い方が前、`None` は `Some` の前（Rust と同じ）。`sorted()`、`is_sorted()`、`sort_by_key`、ヒープのキーが対象になる。
- `<`、`<=`、`>`、`>=` を、`Bool` および比較できる型や `Ord` 実装型を要素とするタプル（辞書式）と同じ型の物理量（SI 換算値で比較）に広げる。タプルは IEEE 754 の部分順序で比べ、決定に関わる要素が NaN なら偽（Rust の `PartialOrd` と同じ）。配列の `<` は [ADR 0107](0107-elementwise-vectors-matrices.md) の要素ごとの演算のまま変えない。`Option` の `<` は加えない。

### 数値

- `F64` と `F32` の定数 `MAX`、`MIN`、`MIN_POSITIVE`、`EPSILON`、`INFINITY`、`NEG_INFINITY`、`NAN`。定数畳み込みと native の直接経路でも同じ値になる。js では非有限の値を `Infinity`、`-Infinity`、`NaN` で出力する。
- 浮動小数点数の `is_nan()`、`is_infinite()`（`F16`、`BF16`、`F32` も）、`F64` の `cbrt()`、`to_bits()`（`U64`）、`F64.from_bits(bits)`。`hypot`、`atan2`、`signum`、`clamp` は既存。
- `Int` とすべての固定幅整数に `wrapping_sub`、`wrapping_mul`、`wrapping_neg`、`saturating_sub`、`saturating_mul`、`rem_euclid`、`div_euclid`、`checked_neg`、`checked_abs`、`checked_pow`、`signum`、`to_string_radix(r)`。固定幅整数に `abs()` と `pow(n)` を加え、範囲外は `SHK-R001`、`pow` の負の指数は `Int` の `**` と同じく `SHK-R007`。`checked_pow` は負の指数で `None`。Euclid 除算の 0 除算は `SHK-R002`、桁あふれは `SHK-R001`。
- `Int.parse_radix(s, r)` は Rust の `i64::from_str_radix` と同じ規則（先頭に1個の `+` または `-`、大文字小文字を区別しない数字）で `Option[Int]` を返す。`to_string_radix` は小文字。基数は 2 から 36 までで、範囲外は `SHK-R007`「invalid radix: expected 2..=36」。`Int.to_char()` は `Char.from_int` と同じ。
- `Int.clamp` は既存の `Ord` の既定メソッドで足りるので加えない。

### 停止

`panic(message)`、`todo()`、`unreachable()` は型 `Never` の式で、新しい実行時コード `SHK-R012` で止まる。メッセージは順に `message`、`not yet implemented`、`entered unreachable code`。`SHK-R003`（`assert` と `unwrap`）と分けたのは、利用者が明示的に止めたことを診断から区別できるようにするため。同じ名前の利用者の関数があればそちらを呼ぶ。プレリュードの値の名前（`PRELUDE_VALUES`）には加えず、`format` や `eprintln` と同じく呼び出しの形で認識するので、既存の Edition 2026 の名前表は変わらない。

### 複合代入

`String` の `+=` と、物理量の `+=` と `-=` を許す。意味は `x = x + y` と同じ。利用者の型の演算子トレイト（[ADR 0104](0104-standard-traits-and-derive.md)）による複合代入は今回は扱わない。`x = x + y` と書けば同じ結果になる。

### コールバックのエフェクト

組み込みの高階メソッドのうち、呼び出しの中でコールバックを使い終える即時のものは、[行多相のエフェクト](0050-effects.md)を持つ関数として型付けする。コールバックが `Console` などのエフェクトを持てば、そのエフェクトは呼び出し元に必要になる。対象はイテレータの `all`、`any`、`find`、`position`、`find_map`、`fold`、`try_fold`、`reduce`、`for_each`、`min_by`、`max_by`、`min_by_key`、`max_by_key`、`partition`、`group_by_key`、`top_k_by_key`、`bottom_k_by_key`、配列の `sort_by`、`sort_by_key`、`binary_search_by_key`、`partition`、`group_by_key`、`top_k_by_key`、`bottom_k_by_key`、`Option` と `Result` の `map`、`and_then`、`filter`、`or_else`、`unwrap_or_else`、`map_err`、辞書の `update`、`upsert`、`filter`、`map_values`、`Array.from_fn`。

`map`、`filter`、`scan` などの遅延アダプタは純粋なコールバックだけを受け付ける。コールバックはアダプタを作った時点ではなく後の走査で呼ばれ、イテレータは値として別の関数（エフェクトを宣言していない関数を含む）へ渡せる。エフェクトをイテレータの型に記録しない限り、走査する側でエフェクトを要求できないので、作成時に要求する案は健全でない。エフェクトを持つ処理は `for_each`、`fold`、`for` 文の本体に書く。

Edition 2026 の表のメソッドの型は純粋な形のまま記録する。行変数を付けても純粋な呼び出しの型は変わらないので、既存の表と互換である。

## 採らなかったもの

- テンソルの要素の添字 `t[i]`、`t[(i, j)]` と `norm()`。添字の型検査と自動微分のノード、全バックエンドのテンソル表現に手を入れる必要があり、この ADR の範囲を超える。当面は `t.data()[i]` と `data()` の畳み込みで代用する。
- 型に応じた `collect` と `inspect`（上記）。

## 互換性

既存のプログラムの意味は変わらない。新しい名前は標準メソッドの表に追加するだけで、削除や型の変更はない。`panic`、`todo`、`unreachable` という名前の関数を定義しているプログラムは、引き続きその関数を呼ぶ。全ての追加はインタープリター・native・wasm・js で同じ結果と診断になり、`tests/conformance/collection-numeric-additions.shiki` で確かめる。
