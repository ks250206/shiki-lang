---
title: 単位・テンソル・科学データ
description: 物理量の単位を検査し、行列の積を計算します。数値 CSV の読み書きと CPU・GPU の結果の比較も試します。
---

[Playground で一通り実行する](../../playground/?example=science)

## 電圧と電流から電力を計算する

数値の型と単位を `Quantity` の角括弧に書きます。単位を掛けると次元の指数が足され、割ると引かれます。

```shiki
fn power(voltage: Quantity[F64, Volt], current: Quantity[F64, Ampere]) -> Quantity[F64, Watt] {
  voltage * current
}

fn main() effects { Console } {
  let p = power(Quantity[F64, Volt](3.7), Quantity[F64, Ampere](2.0))
  println(p)
  println(p.value())
}
```

```text title="実行結果"
7.4 Watt
7.4
```

`value()` は数値だけを取り出します。`voltage * current` を `voltage + current` に変えると、次元が違うため `SHK-T010` になります。

| 種類 | 対応している名前 |
| --- | --- |
| 基本単位 | `Kilogram`、`Meter`、`Second`、`Ampere`、`Kelvin`、`Mole`、`Candela` |
| 組立単位など | `One`、`Hertz`、`Newton`、`Joule`、`Watt`、`Volt`、`Ohm`、`MeterPerSecond` |

物理量の数値は `F64` です。[SI 接頭辞を使った変換](../complex/) ができます。摂氏のように原点が異なる単位は扱えません。

## 行列の形状と積

`Tensor[F64, 2, 3]` は2行3列です。行ごとに並べた6個の要素を渡します。転置すると3行2列になるので、元の行列との積は2行2列です。

```shiki
fn main() effects { Console } {
  let a = Tensor[F64, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
  let b = a.matmul(a.transpose())
  println(b.shape())
  println(b.data())
  println(a.mean())
}
```

```text title="実行結果"
[2, 2]
[14, 32, 32, 77]
3.5
```

`*` は同形のテンソルの要素ごとの積です。行列積には `matmul` を使います。`a.matmul(a)` のように内側の長さが合わない式は型検査で拒否されます。

## テンソルの精度

CPU では `F16`、`BF16`、`F32`、`F64` を選べます。配列の入力と `data()` の出力は `F64` です。要素を格納するときと演算結果のテンソルを作るときに、指定した精度に丸めます。`sum()`、`mean()` と CPU の行列積の累積は `F64` です。各次元は正の整数で、最大8次元、合計1,048,576要素までです。

同じ 16 ビットでも、`F16` は 1 の近くで細かい差を区別でき、`BF16` は大きな値を扱えます。1.00390625 は 1 と次の `BF16` のちょうど中間にあり、仮数の末尾が偶数の 1 に丸められます。

```shiki
fn main() effects { Console } {
  let xs = [1.00390625, 1.0078125]
  println(Tensor[F16, 2](xs).data())
  println(Tensor[BF16, 2](xs).data())
  println(70000.0.to_f16().is_finite())
  println(70000.0.to_bf16().is_finite())
}
```

```text title="実行結果"
[1.00390625, 1.0078125]
[1, 1.0078125]
false
true
```

`F16` と `BF16` はソフトウェアで丸めます。GPU の行列積と要素ごとの演算にこの2精度を指定すると `SHK-B001` になります。

## 数値 CSV を読み書きする

`from_csv` はヘッダーなしの有限数値を読み、`Result` を返します。列数が違う場合や数値以外のセルがある場合は `Err` になります。引用符や欠損値を含む CSV は対象外です。

```shiki
fn main() effects { Console } {
  match Tensor[F64, 2, 2].from_csv("1,2\n3,4") {
    Ok(t) => println((t + t).to_csv()),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
2,4
6,8
```

## 行列から未知数を求める

[連立方程式と最小二乗法](../linear/) では、電流と電圧から抵抗と計器のずれを推定します。2 点を通る直線と、6 点の残差の二乗和を最小にする直線を比較できます。

## 信号の周波数を調べる

[FFT と逆 FFT](../fft/) では、電圧の時間波形を周波数ごとの振幅に変換します。二つの正弦波の合成とハン窓の効果をブラウザで試せます。

## CPU と GPU の計算を比較する

リポジトリのルートで実行します。`science` は固定のシードから1,027要素の入力を作り、足し算、引き算、掛け算をスカラー計算と照合します。

```sh
cargo run --locked -- science --target cpu --seed 42 --format json
cargo run --locked --features gpu -- science --target gpu --seed 42 --format json
cargo run --locked --features gpu -- run examples/kernel.shiki --target gpu
```

`device` で使用したデバイスを、`maxAbsoluteError` で最大絶対誤差を確認できます。許容値は `0.000001` です。x86-64 の CPU では SSE2 を使います。ほかの CPU ではスカラー計算に切り替えます。

`gpu` 機能には WebGPU 対応アダプターが必要です。制御フローをホストで実行し、`F32` テンソルの要素ごとの四則演算、活性化関数、平方根、縮約、ソフトマックス、行列積と[それぞれの逆伝播](../tensor-grad/)を WGSL で処理します。ソフトウェア Vulkan も利用できます。ネイティブの wgpu で `SHADER_F64` を提供する機器なら、同じ演算に `F64` も使えます。未対応の機器では `SHK-B001` を返し、精度や実行先を暗黙に変更しません。ブラウザ版では CPU で計算します。
