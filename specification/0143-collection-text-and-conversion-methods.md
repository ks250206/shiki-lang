# ADR 0143 — コレクション・文字列・Option・Result のメソッドと固定幅整数の変換を追加する

採用。対象は prelude の組み込みメソッド表、インタープリター・ネイティブ・WASM・JavaScript の実装、`std.semver` の `Version`。新しい構文、予約語、演算子、トップレベルの名前は追加しない。[ADR 0137](0137-option-result-int-f64-methods.md) の続き。

```shiki
fn main() effects { Console } {
  let xs = [3, 8, 1, 9, 4, 8]
  println((xs.retain(fn(x: Int) { x > 3 }), xs.last_index_of(8), xs.chunks_exact(4)))
  println(["12", "7", "x"].iter().map_while(fn(s: String) { s.to_int() }).collect())
  println(("banana".count("an"), "a/b".rsplit("/"), [1, 2].join("+"), (-5i32).to_u32()))
}
```

```text title="実行結果"
([8, 9, 4, 8], Some(5), [[3, 8, 1, 9]])
[12, 7]
(2, ["b", "a"], "1+2", None)
```

## 背景

issue #219 が挙げた不足メソッドのうち、ADR 0137 は `Option`・`Result` の組み合わせと `Int`・`F64` の数値メソッドを追加し、コレクション・文字列・固定幅整数の変換・`semver.Version` の順序を残していた。

## 決定

すべてのターゲットで同じ結果になる次のメソッドを追加する。型は [Edition 2026 の型表](edition-2026.json) に記録する。

- **Option・Result**: `Option.or(other)`、`Option.iter()`（0 個か 1 個の要素）、`Result.or_else(f)`（`f(e)` が新しい `Result` を返し、失敗の型が変わってよい）、`Result[Result[T, E], E].flatten()`。
- **Iterator**: `map_while(f)` は `f` が `Some(y)` を返すあいだ `y` を流し、最初の `None` で終わる遅延アダプタ。`counts()` は要素ごとの出現回数を `Map[T, Int]` で返す。要素は `to_sorted_set` と同じく組み込みのキー型に限る。
- **Array**: `retain(p)`、`starts_with(ys)`・`ends_with(ys)`、`last_index_of(x)`、`chunks_exact(n)`（足りない末尾は捨てる）、`dedup_by_key(f)`・`unique_by_key(f)`、`set(i, x)`。`retain`・`dedup_by_key`・`unique_by_key` のコールバックは呼び出しの中で使い終えるので、他の即時メソッドと同じく呼び出し元のエフェクトを使える。比較はすべて `==` で、`F64` の NaN はどれとも等しくなく、`-0.0` と `0.0` は等しい。`set` は `xs[i] = x` と同じく範囲外を `SHK-R007` にし、`xs = xs.set(i, x)` は `insert` などと同じく一意に所有された配列をその場で書き換える（[ADR 0105](0105-uniqueness-inference.md)）。`join(sep)` の要素型を `String` から `Char`・`Int`・`F64`・`Bool` に広げ、各要素を `println` と同じ表記でつなぐ。
- **Map**: `contains_value(v)`。値を `==` で順に比べる。
- **String**: `char_indices()`（`chars().enumerate()` と同じ、位置はスカラー値の番号）、`rsplit(sep)`、`count(s)`（重ならない出現回数。空文字列は `len() + 1`。Rust の `matches(s).count()` と同じ）、`trim_start_matches(chars)`・`trim_end_matches(chars)`。後の 2 つの引数は既存の `trim_matches` と同じく文字の集合で、部分文字列ではない。
- **固定幅整数**: `I32` などの固定幅整数どうしを `to_u32()`・`to_i8()` などで直接変換する。`Int` からの変換と同じく `Option` を返し、範囲外は `None`。`U128` の上半分は `U128` にだけ変換できる。
- **std.semver**: `Version` に `@derive(Eq)` と `Ord` を実装し、`<`・`sorted`・`max` などで使えるようにする。順序は SemVer 2.0.0 の優先順位（`compare`）で、優先順位が同じなら `cmp` だけがビルドメタデータを比べる（なしが先、次に文字列順）。`cmp` が 0 になるのは `==` が成り立つときだけになる。`compare` はこれまでどおり優先順位だけを返す。

issue #219 のうち次のものは追加しない。

- `Iterator.inspect` と `peekable`: 遅延アダプタのコールバックは純粋でなければならず（ADR 0115）、`inspect` で出力できない。`peekable` は状態を持つ別の型を要するが、イテレータは値として複製され、走査ごとに最初から読み直す。同じ目的には `for` 文、`windows(2)`、`scan` を使う。
- `to_set`・`to_map`: `Map` と `Set` は常に順序付きで、`to_sorted_set`・`to_sorted_map` がその役割を持つ。同じ動作の別名は増やさない。
- `intersperse`、`Map.entry`・`pop_first`・`retain`（`filter` がある）、`Map.from_array`・`Set.from_array`（`iter().to_sorted_map()` がある）、`String.bytes`（`std.bytes.utf8`）、`String.from_chars`（`collect_string`）、`to_f32`、`overflowing_*`・`to_be_bytes`（`std.bytes`）・`checked_shl`・`wrapping_abs`、桁を切り捨てる変換、`Iterator[Quantity].sum`、`@derive(Hash)` 型の `to_sorted_set`。

## 実装

- `crates/shiki-interpreter/src/prelude.rs` の `METHODS` と `signature` に型を追加し、`check.rs` で即時コールバック、`==` の比較、辞書のキーの検査に加える。
- インタープリターは `operations.rs` に実装し、`map_while` はイテレータの段 `Stage::MapWhile` とする。`unique_by_key` は `unique` と同じ重複判定（`unique_indices`）を使う。ネイティブと WASM は同じソースを取り込む。`xs = xs.set(i, x)` のその場での書き換えは、`eval.rs`・`eval/browser.rs`・ネイティブの生成コードと `uniqueness.rs` の `CONSUMING` に加える。
- 固定幅整数の変換は `shiki_syntax::Fixed::convert` で行う。JavaScript は既存の `convertInteger` がどの幅の BigInt も扱う。
- JavaScript は `lower.rs` のメソッド名一覧に加え、`runtime.mjs` で実装する。`join` は要素を `display` で表記する。

## 互換性

追加のみ。`Array[T].join` は以前 `T = String` だけで型検査を通ったので、既存のプログラムの動作は変わらない。`semver.Version` は `@derive(Eq)` を持つようになったが、`==` は以前から構造の比較だった。

## 試験

`tests/conformance/std-api-additions.shiki` で全メソッドの結果と空の入力・NaN・`-0.0`・Unicode・`U128` の境界を確かめ、`crates/shiki-cli/tests/javascript.rs` でインタープリターと JavaScript を比較する。4 つのターゲットで同じ出力になることを確かめた。20 万要素の `xs = xs.set(i, x)` の繰り返しは各ターゲットで線形時間で終わる。`crates/shiki-cli/tests/compatibility.rs` が型表との一致を確かめる。
