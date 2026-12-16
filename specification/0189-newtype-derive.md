# ADR 0189 — `newtype` に `@derive` を付けて基底型のトレイトを導出する

採用。対象は構文解析、型検査、インタープリター、ネイティブ AOT、WASM AOT、JavaScript。新しい構文、予約語、演算子、prelude の名前は追加しない（Issue #246）。

```shiki
@derive(Eq, Hash, Ord, Display, Default)
newtype UserId = Int

fn main() effects { Console } {
  let names: Map[UserId, String] = Map.new().insert(UserId(7), "bob").insert(UserId(1), "ada")
  println(names.get(UserId(1)))
  println([UserId(7), UserId(1)].sorted())
  println(UserId.default())
}
```

```text title="実行結果"
Some("ada")
[UserId(1), UserId(7)]
UserId(0)
```

## 背景

[ADR 0104](0104-standard-traits-and-derive.md) は `@derive(...)` を `struct` と `enum` の前にだけ許していた。`Eq` と `Hash` は構造的で手では実装できない。そのため `newtype UserId = Int` は `Eq`・`Hash`・`Ord` をどの方法でも得られず、`Map` のキー、`Set` の要素、`sorted()` に使えなかった。`Map[UserId, String]` の SHK-T008 は「add @derive(Eq, Hash) to its declaration」と案内するが、案内どおりに書くと SHK-P001「@derive expects a struct or enum」、手で `impl Eq` を書くと SHK-T007「Eq is structural and cannot be implemented by hand」になり、診断が互いに矛盾していた。

## 決定

- `@derive(...)` を `newtype` と `pub newtype` の宣言の直前にも書ける。指定できるトレイトは構造体と同じ `Eq`、`Hash`、`Ord`、`Default`、`Display` で、それ以外は従来どおり SHK-T007「cannot derive 'Clone'; @derive supports Eq, Hash, Ord, Default, Display」。`@derive` を関数などの前に書いたときの SHK-P001 は「@derive expects a struct, enum or newtype」とする。
- 導出は基底型に委ねる。`newtype` は内部で基底型の値を 1 つだけ持つ記録なので、構造体の導出と同じ規則がそのまま基底型に適用される。
  - `Eq`・`Hash` は基底型の `==` とハッシュ、`Ord` は基底型の順序（`cmp`）、`Display` は構造的な表示 `UserId(1)`（[ADR 0124](0124-language-fixes-and-messages.md) と同じ形）、`Default` は基底型の既定値を包んだ値（`UserId(0)`）である。
  - 基底型がそのトレイトを持たなければ、導出の位置で SHK-T007 を報告する。メッセージは内部のフィールド名ではなく基底型を示す（「cannot derive Hash for Score: its base type is F64, and F64 has no hash consistent with ==; …」「cannot derive Ord for Xs: its base type is Array[Int], which does not implement Ord」）。
  - `Ord` と `Hash` は従来どおり `Eq` を要求する（「Hash requires Eq; add @derive(Eq) to Id」）。
- `where` 付きの `newtype` の `Default` は、基底型の既定値が述語を満たすことを型検査の最後に確かめる（[ADR 0111](0111-struct-default-field-values.md) の `invariant` 構造体と同じ扱い）。満たさなければ SHK-T012「the derived default of newtype Pos (the default of its base type) does not satisfy its where predicate; implement Default by hand」。`Default` は手で実装できる。
- `Eq` と `Hash` は引き続き手では実装できない。SHK-T007 の「add @derive(Eq) to the declaration」と SHK-T008 の「add @derive(Eq, Hash) to its declaration」は、`newtype` についても書いたとおりに直せる案内になる。
- `@serde`・`@command`・`@bitfield`・`@packet` は従来どおり `newtype` には付けられない。

## 実装

- 構文解析は `@derive` の後に `newtype` を受け付け、`newtype` を展開した記録（フィールド `@inner` 1 つ）に対して構造体と同じ `derive::impls` を呼ぶ。生成される実装は構造体の導出と同じ Shiki のコードなので、インタープリター、ネイティブ、WASM、JavaScript の各バックエンドは追加の変更なしに同じ結果を出す。
- 型検査の導出の検証（`check_derived`）は `@inner` を「its base type」として報告する。既定値の検証（`verify_default_invariants`）は `where` 付きの `newtype` の検査付き構築子 `N@try_from` も対象にする。

## 互換性

これまで SHK-P001 になっていたプログラムが受理されるだけで、既存のプログラムの意味と出力は変わらない。`shiki compat --against specification/edition-2026.json` の結果は変わらない（字句と名前を追加しない）。

## 試験

- `crates/shiki-interpreter/tests/standard_traits.rs` の `derived_traits_of_a_newtype_delegate_to_its_base_type` で、`Map` のキー、`Set` の要素、`sorted()`、比較、`Default`、`Display`、`where` 付きの `newtype`、タプルの基底型と、基底型がトレイトを持たない場合・`where` を満たさない既定値・手書きの `Eq` の診断を確かめる。
- `tests/conformance/newtype-derives.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。
