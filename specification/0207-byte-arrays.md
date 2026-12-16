# ADR 0207 — バイト列の表現の方針と `Array[Int]`・`Array[U8]` の橋渡し

採用（方針と、互換性を保つ部分の実装）。対象は `std.bytes`（`to_u8`・`from_u8` の追加）と、今後のバイト列の API の設計。言語の意味、構文、予約語、演算子、prelude の名前、既存の関数の型は変えない。Issue #256 の 3 番目の項目「バイト列の表現の将来的な整理方針」に対応する。

```shiki
import std.bytes

fn main() effects { Console } {
  let raw = bytes.utf8("hé").unwrap()
  let narrow: Array[U8] = bytes.to_u8(raw).unwrap()
  println(narrow)
  println(bytes.from_u8(narrow) == raw)
  println(bytes.to_u8([1, 256]))
}
```

```text title="実行結果（interpreter・js・native・wasm）"
[104, 195, 169]
true
Err("byte outside 0..255")
```

## 背景

バイト列は `Array[Int]`（各要素 0..255）で表している。`std.bytes`、`std.binary`、`std.fs` の `read_bytes`・`write_bytes`、HTTP の本文、`Random.bytes`、`@packet` と `@bitfield` の `to_bytes`・`from_bytes`（[ADR 0108](0108-bitfields-and-endian-integers.md)）がすべてこの型を使い、境界の検査（`byte outside 0..255`）はそれぞれの操作が行う。一方、ヘッダーのフィールドやプロトコルの値は `U8`・`U16Be` などの固定幅の整数で書くため、`Array[U8]` で持ちたいプログラムは要素ごとに変換と範囲の検査を書いていた。

## 決定

### Edition 2026 では `Array[Int]` を標準のバイト列とする

- 既存の関数の引数と戻り値の型は変えない。`Array[Int]` を `Array[U8]` や専用の型に置き換えると、Edition 2026 の公開された署名（`specification/edition-2026.json`）が変わり、既存のプログラムが通らなくなる。
- ランタイムは整数の配列を詰めて保持できるので（`Value::packed_bytes`）、`Array[Int]` であることによる記憶の増加は、要素の型が理由で避けられないものではない。

### 境界の橋渡し

- `std.bytes` に `to_u8(data: Array[Int]) -> Result[Array[U8], String]` と `from_u8(data: Array[U8]) -> Array[Int]` を加える。`to_u8` は最初の範囲外の要素で `Err("byte outside 0..255")` を返し、`from_u8` は失敗しない（[ADR 0206](0206-lossless-widening-and-quantity-no-alloc.md) の `Int.from(U8)` と同じく損失がない）。
- どちらも Shiki で書いた関数なので、4 つの実行先で同じ結果になる。

### 今後の方針（未実装）

- 次の版では、不変で詰めて保持する専用の `Bytes` 型を候補とする。`Array[Int]` と `Array[U8]` との間に `From`（失敗しない方向）と `TryFrom`（範囲を検査する方向）を用意し、`std.bytes`・`std.fs`・HTTP の本文・`@packet` は `Bytes` を受け取り返す。
- 既存の版との互換のため、版の切り替え（`shiki compat` が示す非互換）として導入し、Edition 2026 のプログラムには移行の書き換え（`Bytes` と `Array[Int]` の変換の挿入）を用意する。
- それまでは、新しいバイト列の API も `Array[Int]` を使い、`Array[U8]` が要る箇所では上の橋渡しを使う。

## 互換性

`std.bytes` に関数が 2 つ加わるだけで、既存のプログラムの意味と出力は変わらない。

## 試験

`crates/shiki-interpreter/tests/stdlib_expansion.rs`（`std.bytes` の往復と範囲外の要素）。
