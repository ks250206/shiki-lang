---
title: 多倍長浮動小数点の精度と丸め
description: 10 の 20 乗に 1 を足す例で、BigFloat の有効ビット数と丸め方向が計算結果にどう影響するかを確かめます。
---

## 足した 1 は残るか

10 の 20 乗に 1 を足してから、元の 10 の 20 乗を引きます。途中の和を何ビットで保持するかによって、答えが変わります。`shiki run examples/bigfloat.shiki` で試せます。

```shiki title="examples/bigfloat.shiki"
import std.exact as e

fn residual(bits: Int) -> Result[String, String] {
  let large = e.bigfloat("1e20", bits, e.HalfEven)?
  let one = e.bigfloat("1", bits, e.HalfEven)?
  let sum = large.add(one, bits, e.HalfEven)?
  Ok(sum.sub(large, bits, e.HalfEven)?.format())
}

fn main() effects { Console } {
  println(residual(53))
  println(residual(128))
}
```

```text title="実行結果"
Ok("0")
Ok("1")
```

`bits` は先頭の 1 を含む 2 進の有効ビット数です。`F64` と同じ 53 ビットでは、10 の 20 乗とその次に表せる数の間隔は 16,384 です。1 を足した和は元の値に丸められ、差が 0 になります。128 ビットなら、この和を正確に保持できます。

`add`、`sub`、`mul`、`div` の最後の 2 引数で、**その演算の結果**の精度と丸め方を決めます。左右の精度は異なっていても構いません。`x.precision()` で精度を読み、`x.round(bits, rounding)` で変更できます。加算で失った 1 は、引き算の精度だけ上げても戻りません。

`add_default`、`sub_default`、`mul_default`、`div_default` は相手だけを受け取ります。結果の精度は左右の大きい方で、`HalfEven` で丸めます。

## 丸める方向を選ぶ

有効 3 ビットでは、−1.125 は −1.25 と −1 のちょうど中間です。大きさを 2 進数で書くと、両端は `1.01` と `1.00` です。`HalfEven` は末尾のビットが 0 の方を選びます。

| 丸め方 | 選ぶ値 | −1.125 を 3 ビットに丸めた結果 |
| --- | --- | --- |
| `HalfEven` | 最近接、中間なら偶数 | −1 |
| `TowardZero` | 0 の方向 | −1 |
| `Floor` | 負の無限大の方向 | −1.25 |
| `Ceil` | 正の無限大の方向 | −1 |

## 分数を読み、十進数で表示する

`Rational.to_bigfloat` は分数を直接丸めます。次の例では 7 分の 1 を 4 ビットで下側と上側に丸めて挟みます。最後に、同じ分数から 128 ビットで計算し直し、小数点以下 30 桁で表示します。

```shiki
import std.exact as e

fn seventh() -> Result[String, String] {
  let x = e.rational("1/7")?
  let low = x.to_bigfloat(4, e.Floor)?
  let high = x.to_bigfloat(4, e.Ceil)?
  assert low.compare(high)? == -1
  let value = x.to_bigfloat(128, e.HalfEven)?
  let display = value.to_decimal(30, e.HalfEven)?
  Ok(low.format() + " " + high.format() + " " + display.format())
}

fn main() effects { Console } {
  println(seventh())
}
```

```text title="実行結果"
Ok("0.140625 0.15625 0.142857142857142857142857142857")
```

- `println(x)` と `format()` は保持している 2 進値を正確に十進表記します。長くなるときは [Decimal](../standard/) に変換して表示桁数を決められます。`to_decimal` の小数桁数は 0〜1,024 です。
- `compare` は数値として比較し、小さい順に −1、0、1 を返します。`==` は精度も比較します。
- `BigInt`、`Rational`、`Decimal` と異なり、`BigFloat` には `+` や `<` などの演算子がありません。演算ごとに結果の精度と丸め方を指定するためです（[ADR 0086](https://github.com/ks250206/shiki-lang/blob/main/specification/0086-exact-arithmetic-and-quad.md)）。
- `bigfloat` の入力には `"-1.25"` や `"3.5e-12"` のような十進文字列を使います。入力は 16,384 バイトまで、十進の指数は −8,192〜8,192 です。
- 精度は 2〜4,096 ビット、丸めた後の 2 進の指数は −8,192〜8,191 です。範囲外、不正な入力、0 除算は `Err` になります。ゼロの符号は区別しません。
