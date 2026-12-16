# ADR 0206 — 損失のない数値の拡大を組み込みの `From` にし、`@no_alloc` で物理量をスカラーとして扱う

採用。対象は型検査器（組み込みの `From` 変換、`F32` などの名前を静的呼び出しの型として解決すること、`@no_alloc` の検査）、インタープリター・ネイティブ・WASM の `@from` フック、JavaScript。新しい構文、予約語、演算子、prelude の名前は追加しない。Issue #256 の 1・2 番目の項目に対応する。

```shiki
@no_alloc
fn joule_heat(current: Quantity[F64, Ampere], r: Quantity[F64, Ohm]) -> Quantity[F64, Watt] {
  current.powi(2) * r
}

fn main() effects { Console } {
  let len: U16 = 1500
  let bytes: U8 = 200
  println(Int.from(len) + Int.from(bytes))
  println((U32.from(len), I32.from(bytes), I128.from(Int.MIN)))
  println(F64.from(1.5.to_f32()))
  println(joule_heat(Quantity[F64, Ampere](2.0), Quantity[F64, Ohm](3.0)))
}
```

```text title="実行結果（interpreter・js・native・wasm）"
1700
(1500, 200, -9223372036854775808)
1.5
12 Watt
```

## 背景

- `U16` や `U8` の値は必ず `Int` に収まるが、`to_int()` は `Option[Int]` を返すので毎回 `unwrap()` が要った。`Int.from(x)` は `I8`〜`I32`・`U8`〜`U32` から使えたが、固定幅どうしの拡大（`U16.from(u8)`、`U64.from(u32)`、`I128.from(n)`）と浮動小数点数の拡大（`F64.from(f32)`、`F32.from(f16)`）は `try_from` を通す必要があった。
- [ADR 0106](0106-no-alloc.md) は物理量・複素数・テンソルをスカラーとして扱わず、`Quantity` の演算を `@no_alloc` の関数で拒否していた。物理量は単位を型に持つ 1 つの `F64` で、ネイティブの direct 経路でも `f64` そのもの（[ADR 0156](0156-native-direct-structs-and-quantities.md)）である。

## 決定

### 損失のない拡大

次の変換を組み込みの `From` とし、`U.from(x)` と `x.into()` で使えるようにする。値は変わらず、失敗しない。

- 固定幅の整数から、より広い固定幅の整数へ。符号のない型から符号のない型・符号付きの型へ、符号付きの型から符号付きの型へ（`U8 → U16・U32・U64・U128・I16・I32・Int・I128`、`I8 → I16・I32・Int・I128`、`U64 → U128・I128` など）。符号付きから符号なしへは負の値があるので含めない。
- `Int`（`I64`）から `I128` へ。
- `F16`・`BF16`・`F32` から `F64` へ、`F16`・`BF16` から `F32` へ。
- 従来の `I8`〜`I32`・`U8`〜`U32` から `Int` と `F64` への変換はそのまま残す。

`F16`・`BF16`・`F32` は静的な呼び出しの型として解決する（`F32.from(h)`）。その結果、ほかの標準トレイトの静的な呼び出し（`F32.default()` など）も型として解決する。

`to_int()` は従来どおり `Option[Int]` を返す（利用者の決定）。失敗しない変換が要る場合は `Int.from(x)` を使う。損失のある変換（`Int.from(u64)`、`F32.from(f64)`、`F64.from(int)`）は従来どおり `SHK-T007`「Int does not implement From[U64]」で、`try_from` を使う。

### `@no_alloc` の物理量

- `@no_alloc` の検査で `Quantity[F64, U]` をスカラーとして扱う。物理量どうしの算術、比較、複合代入、スカラーを返す組み込みのメソッド（`value`、`powi`、`sqrt` など）は割り当てではない。
- ADR 0106 の「物理量・複素数・テンソルはスカラーとして扱わない」は「複素数・テンソルは」に改める。複素数は 2 つの成分、テンソルは配列を持つ値なので、従来どおり割り当てとみなす。
- インタープリターなどが物理量を内部で数値データとして保持することは、ADR 0106 の「処理系の内部の管理領域」と同じく保証の対象外である。保証は言語の値のモデルについてのもので、物理量はそこでスカラーである。
- 物理量を文字列にする操作（`to_string`、`println`）は従来どおり拒否する。

## 互換性

- これまで `SHK-T007` で拒否していたプログラムの一部を受け付けるだけで、既存のプログラムの意味と出力は変わらない。
- `F32` などを名前に持つ利用者の宣言は従来どおり優先する。

## 試験

`tests/conformance/lossless-conversions.shiki`（4 つの実行先で同じ出力）、`crates/shiki-interpreter/tests/standard_traits.rs` の `lossless_widenings_are_builtin_from`、`crates/shiki-interpreter/tests/no_alloc.rs` の `quantities_are_scalars_and_complex_values_still_allocate`。
