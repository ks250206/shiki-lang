---
title: 補間・積分・最適化・微分方程式（硬い問題を含む）・疎行列・フィッティング・統計
description: std.numeric と std.stats の純粋な関数を解析解や SciPy と比較します。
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

## 硬い反応速度式を解く

速い反応と遅い反応が混ざった速度式は、陽的な `rk45` では刻みが極端に小さくなり、試行回数の上限に達します。このような硬い（stiff）問題には `stiff(f, a, b, initial, atol, rtol)` を使います。引数は `rk45` と同じです。L 安定な 2 段の Rosenbrock 法（ROS2）で、各段の線形方程式に使うヤコビ行列は自動微分で求めます。時刻も状態に加えて微分するので、`f` が時刻に依存しても構いません。`stiff_path(f, times, initial, atol, rtol)` は単調な時刻の列の各点での状態を返します。最初の時刻が初期時刻です。

```shiki
import std.numeric as num

// Robertson: A -> B (0.04), 2B -> B + C (3e7), B + C -> A + C (1e4)
fn rates(t: F64, y: Array[F64]) -> Array[F64] {
  let forward = 0.04 * y[0] - 1.0e4 * y[1] * y[2]
  let pair = 3.0e7 * y[1] * y[1]
  [-forward, forward - pair, pair]
}

fn main() -> Result[Unit, String] effects { Console } {
  let path = num.stiff_path(rates, [0.0, 0.4, 4.0, 40.0], [1.0, 0.0, 0.0], 1.0e-10, 1.0e-5)?
  for y in path {
    println(format("A {:.4f}  B {:.3e}  C {:.4f}", y[0], y[1], y[2]))
  }
  Ok(())
}
```

```text title="実行結果"
A 1.0000  B 0.000e0  C 0.0000
A 0.9852  B 3.386e-5  C 0.0148
A 0.9055  B 2.240e-5  C 0.0945
A 0.7158  B 9.186e-6  C 0.2842
```

値は SciPy の `solve_ivp(method="Radau")` と一致します。局所誤差は埋め込まれた 1 次解との差の二乗平均で評価し、刻みを 0.2〜5 倍の範囲で調整します。2 次の解法なので、相対許容誤差を 1e-7 より厳しくすると刻み数が増えます。状態は 256 成分まで、刻みは 200,000 回までです。時間を逆向きに積分することもできますが、減衰の速い問題を逆向きに解くと誤差が指数的に増えるため、適切な問題にだけ使ってください。

`rk45` も、試行した段の値が発散した場合は刻みを縮めて再試行します。刻みの上限や下限に達したときのエラーには、硬い問題の可能性を示す文言が付きます。

## ピークを非線形最小二乗で当てはめる

`curve_fit(model, x, y, initial)` は Levenberg–Marquardt 法で `y ≈ model(x, p)` となるパラメーター `p` を求めます。モデルは `fn(F64, Array[F64]) -> F64` です。各点のヤコビ行列は[自動微分](../autodiff/)で計算するので、微分できる演算（`exp`、`pow`、`atan2` など）を自由に使えます。XRD や XPS のピーク、減衰曲線、速度式の当てはめに向いています。

```shiki
import std.numeric as num

// Gaussian peak on a constant background: p = [height, center, width, base]
fn peak(x: F64, p: Array[F64]) -> F64 {
  let z = (x - p[1]) / p[2]
  p[0] * (-0.5 * z * z).exp() + p[3]
}

fn main() -> Result[Unit, String] effects { Console } {
  let x = (0..<81).map(fn(i: Int) { 0.5 * i.to_f64() }).collect()
  let y = x.iter().map(fn(v: F64) { peak(v, [3.0, 18.0, 2.5, 0.4]) + 0.02 * (3.7 * v).sin() }).collect()
  let fit = num.curve_fit(peak, x, y, [2.0, 17.0, 3.0, 0.0])?
  for i in 0..<4 {
    println(format("p{} = {:.4f} ± {:.4f}", i, fit.params[i], fit.errors[i]))
  }
  println(format("R² = {:.5f}", fit.r_squared))
  Ok(())
}
```

```text title="実行結果"
p0 = 2.9999 ± 0.0061
p1 = 18.0000 ± 0.0057
p2 = 2.4998 ± 0.0062
p3 = 0.4002 ± 0.0020
R² = 0.99974
```

戻り値の `CurveFit` には `params`、標準誤差 `errors`、共分散行列 `covariance`、残差 `residuals`（`y - model`）、重み付きの残差平方和 `chi_square`、自由度で割った `reduced_chi_square`、決定係数 `r_squared`、反復回数 `iterations` があります。共分散は SciPy の `curve_fit` の既定と同じく `reduced_chi_square` で尺度を合わせます。

`curve_fit_with(model, x, y, initial, options)` では範囲、固定するパラメーター、測定誤差を指定できます。`fit_options(count)` は範囲なし、全パラメーター可変、重み 1 の設定を返します。

```shiki
import std.numeric as num

fn peak(x: F64, p: Array[F64]) -> F64 {
  let z = (x - p[1]) / p[2]
  p[0] * (-0.5 * z * z).exp() + p[3]
}

fn main() -> Result[Unit, String] effects { Console } {
  let x = (0..<81).map(fn(i: Int) { 0.5 * i.to_f64() }).collect()
  let y = x.iter().map(fn(v: F64) { peak(v, [3.0, 18.0, 2.5, 0.4]) + 0.02 * (3.7 * v).sin() }).collect()
  let base = num.fit_options(4)
  let options = num.FitOptions {
    lower: [0.0, 0.0, 0.1, base.lower[3]],
    upper: [10.0, 40.0, 2.0, base.upper[3]],
    vary: [true, true, true, false],
    sigma: [],
    max_iterations: 200,
    tolerance: 1.0e-10,
  }
  let fit = num.curve_fit_with(peak, x, y, [2.0, 17.0, 1.5, 0.4], options)?
  println(format("height {:.3f}, center {:.3f}, width {:.3f}, base {:.3f}", fit.params[0], fit.params[1], fit.params[2], fit.params[3]))
  println(format("base error {}", fit.errors[3]))
  Ok(())
}
```

```text title="実行結果"
height 3.313, center 18.000, width 2.000, base 0.400
base error 0
```

| フィールド | 意味 |
| --- | --- |
| `lower`、`upper` | 各パラメーターの範囲。範囲外の初期値は範囲内に移す。範囲に達して外へ進もうとするパラメーターはその反復で固定し、残りを最適化する |
| `vary` | `false` のパラメーターは初期値のまま固定し、標準誤差と共分散は 0 |
| `sigma` | 空なら重み 1。各点の測定誤差を渡すと残差をその値で割る |
| `max_iterations`、`tolerance` | 反復の上限と、残差平方和またはパラメーターの相対変化による収束判定 |

標本数が可変パラメーター数以下、範囲が逆転している、モデルが使わないパラメーターがあり推定できない、上限回数で収束しない場合は `Err` です。複数ピークの連結（XPS の 2p₃/₂ と 2p₁/₂ の分裂幅や面積比など）は、モデルの中で一方のパラメーターからもう一方を計算して表します。

## 測定値を要約して検定する

`std.stats` は有限な `Array[F64]` の平均、分散、中央値、分位点、t 検定、相関、単回帰を計算します。p 値は両側です。結果は SciPy の `scipy.stats` と照合しています。

```shiki
import std.stats as stats

fn main() -> Result[Unit, String] effects { Console } {
  let before = [1.02, 1.10, 0.98, 1.05, 1.07]
  let after = [1.21, 1.18, 1.25, 1.19, 1.23, 1.30]
  println(format("mean {:.3f} ± {:.3f} (SD)", stats.mean(before)?, stats.std(before, 1)?))
  println(format("median {:.3f}, 90th percentile {:.3f}", stats.median(after)?, stats.quantile(after, 0.9)?))
  let t = stats.ttest_ind(before, after, false)?
  println(format("Welch t = {:.3f}, dof = {:.2f}, p = {:.2e}", t.statistic, t.dof, t.p_value))
  let fit = stats.linregress([1.0, 2.0, 3.0, 4.0, 5.0], [2.0, 4.1, 5.9, 8.3, 9.7])?
  println(format("slope {:.3f} ± {:.3f}, R² = {:.4f}", fit.slope, fit.slope_error, fit.r_squared))
  Ok(())
}
```

```text title="実行結果"
mean 1.044 ± 0.046 (SD)
median 1.220, 90th percentile 1.275
Welch t = -6.668, dof = 8.48, p = 1.21e-4
slope 1.960 ± 0.078, R² = 0.9952
```

| 関数 | 内容 |
| --- | --- |
| `mean`、`variance(xs, ddof)`、`std(xs, ddof)`、`sem` | `ddof = 1` で標本分散。`sem` は平均の標準誤差 |
| `median`、`quantile(xs, q)`、`rank` | 分位点は NumPy の既定と同じ線形補間。`rank` は同順位に平均順位を付ける |
| `ttest_1samp(xs, mu)`、`ttest_ind(a, b, equal_var)`、`ttest_rel(a, b)` | 1 標本、独立 2 標本（`false` で Welch）、対応のある 2 標本。`Test` の `statistic`、`p_value`、`dof` を返す |
| `pearson`、`spearman` | 相関係数と、t 分布による p 値 |
| `linregress(x, y)` | 傾き・切片とその標準誤差、相関係数、決定係数、傾きの p 値 |
| `normal_cdf`、`t_cdf`、`t_two_sided`、`beta_inc`、`gamma_inc`、`ln_gamma` | 分布関数と特殊関数 |

標本数が足りない、分散が 0、非有限の値を含む場合は `Err` です。

