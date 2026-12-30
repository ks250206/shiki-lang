---
title: 単位付き複素数と抵抗
description: 複素インピーダンスを組み立て、実部と虚部、絶対値と偏角を求めます。SI 接頭辞と派生単位を使って抵抗を計算します。
---

[Playground で例を開く](../../playground/?example=complex) · [同梱プログラム](https://github.com/ks250206/shiki-lang/blob/main/examples/complex.shiki)

## 実部と虚部からインピーダンスを作る

交流回路で電圧を電流で割った複素数をインピーダンスと呼びます。例えば実部が 3 Ω、虚部が −4 Ω のとき、絶対値は 5 Ω です。

```shiki
fn main() effects { Console } {
  let v = Complex(Quantity[F64, Volt](1.5), Quantity[F64, Volt](-2.0))
  let i = Quantity[F64, Ampere].from_milli(500.0)
  let z: Complex[Quantity[F64, Ohm]] = v / i
  println(z.real())
  println(z.imag())
  println(z.abs())
  println(z.conj())
  assert z.is_finite()
}
```

```text title="実行結果"
3 Ohm
-4 Ohm
5 Ohm
Complex(3, 4) Ohm
```

`Complex(3.0, -4.0)` の型は `Complex[F64]` です。単位を付けるときは両成分の次元を揃えます。`.abs()` は成分と同じ単位を保ち、どのターゲットでも `hypot` と同じ値になります。`.arg()` はラジアンで表した `F64` を返します。原点の偏角には物理的な意味がありません。

## 単位式と接頭辞

`Volt / Ampere` と `Ohm` は同じ次元です。`*` と `/` は左から順に計算し、`^` で整数乗を指定します。`Siemens / Meter`、`Second ^ -1`、`(Meter / Second) ^ 2` のように書けます。`Hz` は `Hertz` の別名です。

```shiki
fn main() effects { Console } {
  let l = Quantity[F64, Meter].from_milli(1.0)
  let area = Quantity[F64, Meter ^ 2](0.0001)
  let sigma = Quantity[F64, Siemens / Meter](2.0)
  let r: Quantity[F64, Ohm] = l / (sigma * area)
  println(r)
  println(l.in_micro().to_fixed(0).unwrap_or("invalid"))
}
```

```text title="実行結果"
5 Ohm
1000
```

`from_milli` は数値に 10⁻³ を掛けてから物理量を作り、`in_micro` は値を 10⁻⁶ で割って返します。`nano`、`micro`、`milli`、`centi`、`kilo`、`mega`、`giga` などの SI 接頭辞を使えます。係数は式全体に一度だけ掛かります。1 mm² の面積なら `Quantity[F64, Milli[Meter] ^ 2](1.0)` と書きます。[指定した単位に換算して表示する例](../science/) もあります。

この抵抗式は一様なバルク伝導を仮定します。入力の有限性と正の値を [契約](../contracts/) で確認しても、演算結果にはオーバーフローやゼロ除算が起こり得ます。`.is_finite()` で結果も確認してください。
