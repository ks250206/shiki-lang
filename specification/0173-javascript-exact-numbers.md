# ADR 0173 — JavaScript で `std.exact` の正確な数を計算する

採用。対象は JavaScript の出力（`crates/shiki-cli/src/backend/javascript`）。言語の意味、構文、予約語、演算子、prelude の名前、ほかのターゲットは変えない。Issue #221 に対応する。

```shiki
import std.exact

fn main() -> Result[Unit, String] effects { Console } {
  let third = exact.ratio(1, 3)?
  println(third + exact.ratio(1, 6)?)
  println(exact.bigint("123456789012345678901234567890")? * exact.bigint("1000000000000")?)
  println(exact.decimal("0.1")? + exact.decimal("0.2")?)
  Ok(())
}
```

```text title="実行結果"
1/2
123456789012345678901234567890000000000000
0.3
```

## 背景

`std.exact` の多倍長整数・有理数・10 進数・`BigFloat`・区間（[ADR 0086](0086-exact-arithmetic-and-quad.md)、[ADR 0053](0053-bigfloat.md)）は、正規の文字列を持つ構造体と、インタプリタの `standard/exact.rs` の基本操作（`BigInt.*`・`Rational.*`・`Decimal.*`・`BigFloat.*`・`Interval.*`）でできている。JavaScript の出力は基本操作を持たず、ビルド時に `SHK-B001` になっていた。

## 決定

- `exact.mjs` に基本操作を JavaScript の `BigInt` で実装する。値はインタプリタと同じ正規の文字列で持ち、入力の検査、4096 バイトの上限（`exact number exceeds 4096 bytes`）、べき乗の事前の大きさの見積もり、10 進数の桁数の上限、丸め、`BigFloat` の精度と指数の上限、区間の外向きの丸め、すべての誤りの文言を `exact.rs` に合わせる。
- 有理数から `F64` への変換は正しく丸めた最近接の値にし、区間の端は 1 ulp 外へ広げる。
- `+`・`-`・`*`・`/`・`%`・比較・単項の `-` は、ランタイムの演算子が `std::exact` の構造体を見分けて `exact.mjs` に渡す。0 による除算は `SHK-R002`、そのほかの拒否は `SHK-R001` で、インタプリタと同じ位置と文言である。表示は正規の文字列である。
- `exact.mjs` は `std::exact` の構造体を含むプログラムにだけ付ける。

## 結果

- `std.exact` を使うプログラムが JavaScript でインタプリタと同じ出力と診断になる。`examples/exact.shiki` と `examples/bigfloat.shiki` も同じである。
- 計算量は `BigInt` の演算による。4096 バイトの上限があるので 1 回の操作は有界である。

## 試験

- `tests/conformance/exact-numbers.shiki`: 4 ターゲットで照合し、`crates/shiki-cli/tests/javascript.rs` の照合の一覧に加える。
- `crates/shiki-cli/tests/javascript.rs`: 0 による除算と剰余、上限を超える積、4096 桁の符号反転のトラップの位置と文言をインタプリタと照合する。
