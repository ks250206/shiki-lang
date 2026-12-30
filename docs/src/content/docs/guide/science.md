---
title: 単位・テンソル・科学データ
description: 物理量の単位を検査し、行列の積を計算します。数値 CSV の読み書きと CPU・GPU の結果の比較も試します。
---

[Playground で一通り実行する](../../playground/?example=science)

## 電圧と電流から電力を計算する

<!-- shiki-guide science: Quantity で物理量の単位をコンパイル時に検査する -->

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

同じ次元の量どうしの比のような無次元量（`One`）は、単位を付けずに数値だけを表示します。`Quantity[F64, Meter](3.0) / Quantity[F64, Meter](2.0)` は `1.5` と表示されます。

## Stage 2 で換算単位を宣言する

`unit` で既存の単位式に名前と倍率を付けます。たとえば `measures.shiki` に次の宣言を書きます。

```text
module measures
pub unit km = 1000 * Meter
pub unit ms = Milli[Second]
pub unit kWh = Kilo[Watt] * Hour
```

モジュールに別名を付けても、使う単位だけを取り込んでもかまいません。`format_unit` は宣言した名前を単位記号として使います。

```text
import measures as u
import measures.{ms}
unit route = u.km

fn main() effects { Console } {
  let d = Quantity[F64, route](2.5)
  println(d)
  println(d.format_unit(u.km, 3))
  println(d / Quantity[F64, ms](500.0))
}
```

順に `2500 Meter`、`2.50 km`、`5000 MeterPerSecond` と表示します。構築時に一度だけ倍率を掛けます。型注釈では次元を検査します。`d.value()` は SI 単位の値を、`d.to(u.km)` はキロメートルでの値を、それぞれ `F64` で返します。

倍率を明記する場合は正の有限な数値リテラルを使います。`eV`、`Angstrom`、`bar` は組み込みです。名前の重複、循環参照、独自のオフセット、摂氏や華氏の別名はエラーです。温度差には `DeltaKelvin` を使います。未知の次元は 0 乗する場合もコンパイル時に `SHK-T010` になります。無次元は `One` と書きます。Stage 0 専用 CLI では、取り込み先も含めて単位・次元宣言や `Quantity[F32, ...]` があると `SHK-B002` になります。

### ユーザー定義の基本次元（疎な次元表）

Stage 2 では、次元を `(完全修飾次元 ID, 非零の 16 ビット符号付き指数)` のソート済み疎テーブルとして表現します。通貨・ピクセル・角度などのドメイン固有の基本次元を `dimension` で宣言し、その上に `unit` を定義して SI 次元と自由に合成できます。

```text
module finance
pub dimension Currency
pub unit USD: Currency
pub unit Cent: Currency = 0.01 * USD
```

```text
import finance as fin
import finance.{USD}
dimension Pixel
unit px: Pixel
unit rem: Pixel = 16 * px
unit rate = USD / Hour

fn main() effects { Console } {
  let a: Quantity[F64, fin.Currency] = Quantity[F64, USD](12.0)
  let b = Quantity[F64, fin.USD](3.0)
  let total = a + b
  println(total)
  println(total.format_unit(fin.Cent, 4))
  println(Quantity[F64, rem](2.0).to(px))
  println((Quantity[F64, rate](3600.0) * Quantity[F64, Hour](1.0)).to(USD))
}
```

ユーザー定義の基本次元は宣言モジュール単位で厳密な公称型です。別々のモジュールが同名の `pub dimension Token` を宣言しても完全修飾 ID（`a::Token` と `b::Token`）が異なるため単一化せず、誤った混用を防ぎます。一方、同じモジュールを別名インポート（`fin.USD`）と選択インポート（`USD`）で参照した場合は同一の次元として単一化します。可視性は通常の `pub`、`pub(pkg)`、非公開に従い、公開次元や単位倍率を変更すると増分検査キャッシュも自動で再検査されます。

### 単精度の物理量（`Quantity[F32, U]`）

`Quantity[T, U]` のスカラー型 `T` は閉じた集合 `{F32, F64}` に対応します（`Int` や `String` の指定、および `Quantity[F32, U]` と `Quantity[F64, U]` の混在はコンパイルエラーになります）。

```text
fn main() effects { Console } {
  let d = Quantity[F32, Meter](1250.0f32)
  let t = Quantity[F32, Second](25.0f32)
  let v = d / t
  println(v)
  println(d.to(Kilo[Meter]))
  println(d.format_unit(Kilo[Meter], 3))
}
```

Core VM・Native Core・WasmGC・JS Core の 4 バックエンド間で結果と表示が完全一致するよう、`Quantity[F32, U]` の IEEE 754 binary32 丸め点（`round_f32`）を次のように定めています。

- **構築** `Quantity[F32, U](x)`（`x: F32`）: 倍率 1.0・オフセット 0.0 なら `x` をそのまま格納します。換算がある場合は `x` を `F64` へ拡幅して `x_f64 * scale_f64 + offset_f64` を計算し、最後に一度だけ `round_f32` します。
- **算術**（`+`、`-`、`*`、`/`、スカラー倍、`abs`、`sqrt`、`min`、`max`、`pow`/`powi`）: `F32` 値を `F64` へ拡幅して演算し、結果を一度だけ `round_f32` します。単項 `-` は丸めなしで符号反転し、比較は格納済みの `F32` 値どうしを直接比較します。
- **取り出しと換算**: `.value()` は格納済みの `F32` をそのまま返します。`.to(U)` と `.in_<prefix>()` は `F64` で `(x_f64 - offset_f64) / scale_f64` を計算し、一度だけ `round_f32` した `F32` を返します。`.format_unit(U, digits)` はその丸め済み値を整形します。
- **表示と JSON / CSV**: `F32` の最短 10 進表現を用います（通常表示では絶対値が `1e-6` 未満または `1e9` 以上で指数表記）。静的生成の JSON / CSV コーデック（`native`・`wasi`・`wasm-gc` で有効）はデコード時に SI 値を `round_f32` して有限性を検査し、ユーザー定義次元では正規表示ラベルでエンコード・デコードします。Edition 2026 の `Quantity[F64, U]` の動作は一切変わりません。

Native Core で局所的な計算を 10 万回繰り返す実験では、逃避解析を無効にすると一時的な物理量の割り当てが 40 万回、有効にすると 0 回でした。出力はどちらも `1250087500` です。`Option`、クロージャ、`dyn Display` などを通じて外に渡る物理量は従来の表現を保ちます。

## 電池の比容量とイオン伝導度

`Quantity[F64, Milli[Ampere]](2.5)` は 2.5 mA を表します。入力時に A に換算するため、`.value()` は `0.0025` を返します。型注釈の `Milli[Ampere]` と `Ampere` は同じ次元で、代入によって値が再度換算されることはありません。

2.5 mA で 2 時間放電した電池の活物質が 0.05 g なら、比容量は 100 mAh/g です。`.to(単位式)` で指定した単位の `F64` を取り出し、`.format_unit(単位式, 有効数字)` で単位記号付きの文字列を作れます。

```shiki title="units.shiki"
import std.constants as physics

fn main() effects { Console } {
  let current = Quantity[F64, Milli[Ampere]](2.5)
  let time = Quantity[F64, Hour](2.0)
  let mass = Quantity[F64, Gram](0.05)
  let capacity = current * time / mass
  println(capacity.to(Milli[Ampere] * Hour / Gram))
  println(capacity.format_unit(Milli[Ampere] * Hour / Gram, 4))

  let area = Quantity[F64, Centi[Meter]](2.0).powi(2)
  println((current / area).format_unit(Milli[Ampere] / Centi[Meter] ^ 2, 3))
  let conductivity = Quantity[F64, SiemensPerMeter](0.12)
  println(conductivity.format_unit(Milli[Siemens] / Centi[Meter], 3))

  let temperature: Quantity[F64, Kelvin] = Quantity[F64, Celsius](25.0)
  let energy = physics.k_B() * temperature
  println(energy)
  println(energy.format_unit(eV, 5))
}
```

```text title="実行結果"
100
100.0 mAh/g
0.625 mA/cm²
1.20 mS/cm
4.1164049935e-21 Joule
0.025693 eV
```

`capacity.to(Volt)` のように次元の異なる単位を指定すると、実行前に `SHK-T010` になります。`F64` に物理量を掛けると同じ単位、`F64` を物理量で割ると逆数の単位になります。`1.0 / Quantity[F64, Ohm](100.0)` は 0.01 Siemens で、並列抵抗は `1.0 / (1.0 / r1 + 1.0 / r2)` と書けます。単位式では `*` と `/` を左から順に計算します。分母をまとめる場合は `Joule / (Mole * Kelvin)` のように書きます。接頭辞の係数は角括弧全体に一度掛かります。例えば `Centi[Meter] ^ 2` は 10⁻⁴ m²、`Centi[SquareMeter]` は 10⁻² m² です。

| 単位名 | SI への換算 |
| --- | --- |
| `Minute`、`Hour`、`Day` | 60 s、3,600 s、86,400 s |
| `Gram`、`Liter` | 10⁻³ kg、10⁻³ m³ |
| `ElectronVolt`（`eV`） | 1.602176634 × 10⁻¹⁹ J |
| `Angstrom`（`Å`） | 10⁻¹⁰ m |
| `Atmosphere`（`atm`）、`Bar`（`bar`） | 101,325 Pa、100,000 Pa |

接頭辞は `Quecto` から `Quetta` までの SI 接頭辞に対応しています。[以前からの `from_milli` と `in_micro`](../complex/) も使えます。

通常の物理量の表示は SI 単位です。絶対値が 0 より大きく 10⁻⁶ 未満、または 10⁹ 以上の有限値を指数表記にします。`format_unit` の有効数字は 1〜17 桁です。丸めた値の十進指数が −4 未満または有効数字の桁数以上なら指数表記にします。換算には `F64` の丸め誤差があるため、数値を比較するときは許容誤差を決めてください。

## 温度と温度差

`Kelvin`、`Celsius`、`Fahrenheit` は温度を表します。2 つの温度を引くと温度差になり、`DeltaKelvin`、`DeltaCelsius`、`DeltaFahrenheit` に換算できます。温度に温度差を足すと温度に戻ります。

```shiki
fn main() effects { Console } {
  let ice = Quantity[F64, Celsius](0.0)
  let room = Quantity[F64, Celsius](20.0)
  let rise = room - ice
  println(room.format_unit(Fahrenheit, 3))
  println(rise.format_unit(DeltaFahrenheit, 3))
  println((ice + rise).format_unit(Celsius, 3))
}
```

```text title="実行結果"
68.0 °F
36.0 Δ°F
20.0 °C
```

`ice + room` や `rise.to(Celsius)` は型検査で拒否します。原点が異なる `Celsius` と `Fahrenheit` は単独で使います。積・商や接頭辞には `Kelvin` か温度差の単位を使ってください。`Celsius` と `Fahrenheit` で書いた温度は 0 度が絶対零度ではないため、積・商・累乗（`t * 2.0`、`k_B * t`、`t.powi(2)`）は `SHK-T010` になります。絶対温度として計算するときは、`let t: Quantity[F64, Kelvin] = Quantity[F64, Celsius](25.0)` のように `Kelvin` の型に入れてから使います（値は同じで、型が絶対温度であることを示します）。温度の和などの診断は、書いた単位名（`Celsius + Celsius`）で示します。物理量の積と商は SI に換算した値で計算し、計算結果の次元が温度だけになる場合は温度差として扱います。

## 物理量の平方根・整数乗と定数

`.abs()` は次元を保ち、`.min(other)` と `.max(other)` は同じ次元・種類の量を比較します。`.sqrt()` は次元の指数を半分にするため、すべての指数が偶数のときに使えます。`area.sqrt()` で面積から長さが求まります。`length.powi(2)`、`length.pow(2)`、`length ** 2` は同じ面積になります。指数は符号付き 16 ビットの整数リテラルで指定します。

`<`、`<=`、`>`、`>=` は同じ次元・種類の量どうしを SI に換算した値で比べます。`let mut` の変数には `+=` と `-=` も使えます。次元が異なる量の比較や加算は `SHK-T010` です。

```shiki
fn main() effects { Console } {
  let mut walked = Quantity[F64, Kilo[Meter]](1.2)
  walked += Quantity[F64, Meter](300.0)
  println(walked)
  println(walked > Quantity[F64, Meter](1000.0))
  println(Quantity[F64, Celsius](20.0) < Quantity[F64, Celsius](25.0))
}
```

```text title="実行結果"
1500 Meter
true
true
```

`import std.constants as physics` で次の定数を使えます。上の例では `physics.k_B() * temperature` から熱エネルギーを求めています。

| 関数 | 物理定数 | 単位 |
| --- | --- | --- |
| `k_B()` | ボルツマン定数 | J/K |
| `e()` | 電気素量 | C |
| `N_A()` | アボガドロ定数 | mol⁻¹ |
| `F()` | ファラデー定数 | C/mol |
| `R()` | 気体定数 | J/(mol·K) |
| `h()` | プランク定数 | J·s |
| `c()` | 真空中の光速 | m/s |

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

## SIMD でまとめて計算する

`Simd[T, N]` は `N` 個の要素（レーン）をまとめて計算する値です。`T` は `F32`、`F64`、`I8`〜`I64`、`U8`〜`U64`、`Int`、`Bool` のいずれかで、`N` は 1 から 64 までの 2 のべき乗です。`N` には整数リテラルか `const` を書けます。それ以外は `SHK-T002` になります。

```shiki
fn dot(xs: Array[F64], ys: Array[F64]) -> F64 {
  let mut acc: Simd[F64, 4] = Simd.splat(0.0)
  let mut i = 0
  while i + 4 <= xs.len() {
    let a: Simd[F64, 4] = Simd.load(xs, i)
    let b: Simd[F64, 4] = Simd.load(ys, i)
    acc = a.fma(b, acc)
    i += 4
  }
  let mut total = acc.reduce_add()
  while i < xs.len() {
    total = total + xs[i] * ys[i]
    i += 1
  }
  total
}

fn main() effects { Console } {
  let xs = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
  println(dot(xs, xs))
  let v: Simd[F32, 8] = Simd.splat(1.5f32)
  let w = Simd.splat[F32, 8](0.25f32)
  println(v * w + v)
  let m = v.lanes_gt(w)
  println(m.all())
  println(Simd.select(m, w, v).reduce_add())
  let k: Simd[Int, 4] = Simd.load([1, 2, 3, 4, 5], 1)
  println(k * k)
  println(Simd.store([0, 0, 0, 0, 0, 0], 2, k))
  let r: Result[Simd[I32, 4], String] = Simd.from_array([1, 2, 3])
  println(r)
}
```

```text title="実行結果"
285
[1.875, 1.875, 1.875, 1.875, 1.875, 1.875, 1.875, 1.875]
true
2
[4, 9, 16, 25]
[0, 0, 2, 3, 4, 5]
Err("Simd.from_array expected 4 lanes, got 3")
```

- 作成：`Simd.splat(x)`、`Simd.load(xs, offset)`、`Simd.from_array(xs)`（長さが違えば `Err`）。型は注釈か `Simd.splat[F32, 8](x)` で指定します。
- 書き戻し：`v.store(xs, offset)` と `Simd.store(xs, offset, v)` は更新後の配列を返します。配列を他で共有していなければその場で書き換えます。範囲外の `load` と `store` は `SHK-R007` です。
- 演算：`+ - * /`、単項 `-`、`fma`、`min`、`max`、`abs`、`sqrt` はレーンごとに計算します。整数レーンのオーバーフローとゼロ除算はスカラーと同じく `SHK-R001` と `SHK-R002` で止まります。
- 比較：`lanes_eq`、`lanes_ne`、`lanes_lt`、`lanes_le`、`lanes_gt`、`lanes_ge` は `Simd[Bool, N]` のマスクを返します。マスクには `and`、`or`、`xor`、`not`、`any`、`all` と `Simd.select(mask, a, b)` を使えます。`==` は全レーンが等しいかを返します。
- 取り出し：`v[i]`、`len()`、`to_array()`、`replace(i, x)`。`reduce_add`、`reduce_mul`、`reduce_min`、`reduce_max` はレーン 0 から順に畳み込みます。

`fma(b, c)` は `a * b + c` を積と和で 2 回丸めます。融合積和（1 回の丸め）は CPU によって有無が違うため使いません。そのため、すべてのターゲットで結果がビット単位で一致します。`F32` レーンは `F32` のスカラー演算と同じく `F64` で計算して 1 回丸めます。

2・4・8・16 レーンの演算は、レーンごとのスカラー演算に展開します。ネイティブ実行ファイルでは、関数の外へ渡さない `F64`・`Int`・`Bool` のベクトルの配列を確保しません。展開されずに残った `F64`・`Int`・`I64`・`Bool` の演算は C ランタイムの一括ループで処理し、C コンパイラがハードウェアの SIMD 命令に変換します。`Simd` は[すべてのターゲット](../../reference/targets/#明示-simdsimdt-nの対応)で使えます。スカラー値との混在演算（`v * 2.0`）はできません。`Simd.splat(2.0)` と書きます。

## 欠損値を含む列を扱う

[`std.data`](../../reference/std/data/) の `Series[T].values` は `Array[Option[T]]` です。欠損値は `None` で表します。インタープリター、Native、WASI では、値と各行の有効ビットを分けて保持でき、欠損がなければビット列も省けます。欠損したキーはグループを作らず、結合時にはどのキーとも一致しません。JavaScript でも同じ規則で処理します（[ADR 0329](https://github.com/ks250206/shiki-lang/blob/main/specification/0329-packed-nullable-arrays-and-columnar-std-data.md)）。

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
