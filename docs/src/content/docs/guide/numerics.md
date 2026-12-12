---
title: 補間・積分・最適化・微分方程式・疎行列
description: std.numeric の純粋な関数を解析解や手計算と比較します。
---

[Playground で実行](../../playground/?example=numerics)するか、`shiki run examples/numerics.shiki` を使います。`import std.numeric as num` で以下の関数が使えます。すべて `Result` を返します。

| 関数 | 入力と検査例 |
| --- | --- |
| `interpolate(x, y, at)` | 昇順の標本を線形補間。点 (1, 3) と (2, 5) の中点は 4。範囲外はエラー |
| `simpson(f, a, b, n)` | 偶数の区間に分けて積分。0 から 2 までの x³ の積分は 4 |
| `minimize(f, a, b, tolerance)` | 区間に谷が一つある関数の最小点を黄金分割で探索。128 回以内に指定した区間幅に達しない場合はエラー |
| `rk4(f, a, b, initial, n)` | スカラーの初期値問題を古典的 4 次 Runge–Kutta 法で解き、終点の値を返す |
| `csr_mul(offsets, columns, values, x)` | 行を圧縮した疎行列に列ベクトルを掛ける。列番号は 0 から始まり、同じ位置の値は加算 |

## 測定点の面積と勾配を求める

`trapezoid(x, y)` は隣り合う 2 点の高さの平均に座標差を掛けて足します。`cumulative_trapezoid(x, y)` は最初の値を 0 とし、各点までの積分を入力と同じ長さの配列で返します。間隔は不均一でも構いません。

```shiki
import std.numeric as num
fn main() -> Result[Unit, String] effects { Console } {
  let x = [0.0, 1.0, 3.0, 3.0, 0.0]
  let y = [0.0, 2.0, 4.0, 1.0, 0.0]
  println(num.cumulative_trapezoid(x, y)?)
  println(num.trapezoid(x, y)?)
  Ok(())
}
```

```text title="実行結果"
[0, 1, 7, 7, 5.5]
5.5
```

座標を並べ替えず、読み込んだ順に積分します。上の例で 3 から 3 への移動は面積 0、3 から 0 への戻りは −1.5 です。電流を時間で積分すると電荷が得られます。電位を横軸にした CV の面積を電荷に直すときは、掃引方向ごとに符号付きの掃引速度で割ります。

`gradient(x, y)` は単調増加または単調減少する座標で数値微分します。近くの 3 点を通る二次式の傾きを使い、端点も返します。2 点だけなら両端に同じ傾きを返します。折り返し点で掃引を分け、重複した座標を取り除いてください。いずれも同じ長さの有限な `Array[F64]` を 2 本、各 2〜65,536 点受け取ります。

ノイズがある場合は [Savitzky–Golay 法](../timeseries/) で平滑化しながら微分できます。

## 刻みを変えて誤差を確かめる

時間とともに減衰する量を、初期値 1、変化率 −y とします。時刻 1 の厳密解は exp(−1) です。

```shiki
import std.numeric as num
fn main() effects { Console } {
  let rate = fn(t: F64, y: F64) { -y }
  let exact = (-1.0).exp()
  let coarse = num.rk4(rate, 0.0, 1.0, 1.0, 4).unwrap_or(0.0)
  let fine = num.rk4(rate, 0.0, 1.0, 1.0, 16).unwrap_or(0.0)
  assert (fine - exact).abs() < (coarse - exact).abs() / 100.0
  println(fine.to_fixed(6).unwrap_or("?"))
}
```

```text title="実行結果"
0.367879
```

`simpson` と `rk4` の分割数は 1 から 65,536 の固定値です。必要な精度に対して刻みが十分小さいか、分割数を変えて検査してください。

## 刻みを自動で選んで振動を解く

`rk45` は状態とその微分を同じ長さの配列で受け取ります。次の例は位置と速度を同時に積分します。初期位置が 1、初速が 0 のとき、4 分の 1 周期後の速度は −1 です。

```shiki
import std.numeric as num

fn main() -> Result[Unit, String] effects { Console } {
  let f = fn(t: F64, state: Array[F64]) { [state[1], -state[0]] }
  let y = num.rk45(f, 0.0, 1.5707963267948966, [1.0, 0.0], 1.0e-9, 1.0e-9)?
  println((y[1] + 1.0).abs() < 1.0e-7)
  println(num.spline([0.0, 1.0, 2.0], [0.0, 1.0, 0.0], 0.5)?)
  Ok(())
}
```

```text title="実行結果"
true
0.6875
```

最後の 2 引数は絶対許容誤差と相対許容誤差です。Dormand–Prince 法の 4 次と 5 次の差から各成分の局所誤差を推定します。両端の状態量の絶対値の大きい方を相対誤差の基準にし、許容範囲外なら刻みを半分にして再試行します。試行は最大 65,536 回です。

`spline(x, y, at)` は端点で 2 階微分を 0 とする自然 3 次スプラインです。昇順の標本の範囲だけで補間します。`minimize_nd(f, initial, tolerance, steps)` は自動微分した勾配を使い、目的関数が十分に下がるまで歩幅を縮めます。勾配のノルムが許容誤差を満たせない場合は `Err` を返します。
