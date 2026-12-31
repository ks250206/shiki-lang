---
title: 補間・積分・最適化・微分方程式（硬い問題を含む）・疎行列・フィッティング・統計
description: std.numeric と std.stats の純粋な関数を解析解や SciPy と比較します。
---

[Playground で実行](../../playground/?example=numerics)するか、`shiki run examples/numerics.shiki` を使います。`import std.numeric as num` で以下の関数が使えます。すべて `Result` を返します。

| 関数 | 入力と検査例 |
| --- | --- |
| `interpolate(x, y, at)` | 昇順の標本を線形補間。点 (1, 3) と (2, 5) の中点は 4。範囲外はエラー |
| `simpson(f, a, b, n)` | 偶数の区間に分けて積分。0 から 2 までの x³ の積分は 4 |
| `quad(f, a, b, tol)` | 区間を自動で分ける Gauss–Kronrod 積分。端点に `inf()` を指定でき、`quad_error` は推定誤差も返す |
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

## 区間を自動で分けて積分する

`quad(f, a, b, tol)` は 15 点の Gauss–Kronrod 則で積分し、埋め込まれた 7 点 Gauss 則との差を誤差とみなします。誤差が最も大きい区間を二分し、推定誤差の合計が `tol` と `tol × |積分値|` の大きい方以下になるまで続けます。節点は端点に置かないので、`1/√x` のような端点の特異点も積分できます。端点には `num.inf()` とその符号を反転した値を指定できます。

```shiki
import std.numeric as num
fn main() -> Result[Unit, String] effects { Console } {
  let inf = num.inf()
  let (value, error) = num.quad_error(fn(x: F64) { 1.0 / x.sqrt() }, 0.0, 1.0, 1e-10)?
  println(value.to_fixed(8).unwrap_or("?"))
  println(error < 1e-9)
  println(num.quad(fn(x: F64) { 1.0 / (1.0 + x * x) }, -inf, inf, 1e-12)?)
  println(num.quad(fn(x: F64) { (-x).exp() }, 0.0, inf, 1e-12)?)
  println(num.quad(fn(x: F64) { 1.0 / x }, -1.0, 1.0, 1e-10))
  Ok(())
}
```

```text title="実行結果"
2.00000000
true
3.141592653589793
1
Err("quad integrand is not finite at x = 0")
```

- 無限区間は `t` の有限区間に変換します。`[a, ∞)` は `x = a + t/(1−t)`、`(−∞, b]` は `x = b − t/(1−t)`、`(−∞, ∞)` は `x = t/(1−t²)` です。減衰しない関数は `Err` になります。
- `a > b` は符号を反転した値、`a == b` は 0 です。端点の NaN、正でない `tol`、有限でない被積分関数の値は `Err` です。区間の内部の特異点（主値積分）は扱いません。
- 区間は 2,000 個（関数の評価は約 6 万回）までです。それまでに収束しなければ、推定誤差を添えて `Err` を返します。精度の足りない値は返しません。

## 冪剰余と素因数分解

`std.math` の整数論の関数は、`Int` のすべての値でオーバーフローせずに結果を返します。

```shiki
import std.math
fn main() -> Result[Unit, String] effects { Console } {
  println(math.mod_pow(2, 100, 1000000007)?)
  println(math.mod_inverse(3, 11)?)
  println(math.factorize(1000000016000000063)?)
  println(math.primes_up_to(30)?)
  println(math.mod_pow(2, -1, 4))
  Ok(())
}
```

```text title="実行結果"
976371285
4
[1000000007, 1000000009]
[2, 3, 5, 7, 11, 13, 17, 19, 23, 29]
Err("no modular inverse: value and modulus are not coprime")
```

| 関数 | 内容 |
| --- | --- |
| `mod_pow(base, exponent, modulus)` | `0..<modulus` の冪剰余。積は必要なら `I128` で計算する。負の指数は逆元の冪。法が 0 以下なら `Err`、1 なら 0 |
| `mod_inverse(a, modulus)` | `a × x ≡ 1` となる `0..<modulus` の `x`。互いに素でなければ `Err` |
| `factorize(n)` | 重複を含む素因数の昇順。`factorize(1)` は `[]`、0 以下は `Err`。試し割り、決定的 Miller–Rabin 法、Pollard の ρ 法を組み合わせ、63 ビットの半素数も短時間で分解する |
| `primes_up_to(n)` | `n` 以下の素数。奇数だけのエラトステネスの篩。メモリを抑えるため `n` は 10,000,000 まで |
| `is_prime(n)` | 決定的 Miller–Rabin 法。すべての `Int` で正確 |

多倍長整数の冪・最大公約数・平方根は [`std.exact` の `BigInt`](../standard/) を使います。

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

## 軌道を記録してイベントで止める

`rk45` は終点の状態だけを返します。途中の軌道が必要な場合は `rk45_solve(f, a, b, initial, events, opts)` を使います。受理したすべての刻みの時刻と状態を `OdeSolution` で返します。`rk45_path(f, times, initial, events, opts)` は、狭義単調な時刻の列の各点での状態を返します。最初の時刻が初期時刻です。各刻みの 4 次の連続出力（dense output）で補間するので、出力する時刻の数や位置は刻み幅に影響しません。どちらも時間を逆向きにも積分できます。

イベントは `OdeEventSpec` で指定します。`eval` は g(t, y) を返す関数、`direction` は検出する符号変化の向き（`Any`、負から 0 以上への `Rising`、正から 0 以下への `Falling`）、`terminal` が `true` なら根で積分を止めます。受理した各刻みの両端で g の符号を比べ、変化があれば連続出力上で Brent 法により根を倍精度の限界まで求めます。向きは積分の進む向きで判定します。初期時刻で g = 0 の点はイベントに数えません。次の例では、空気抵抗を受けて地面（y = 0）から打ち上げた物体の最高点と着地点を求め、着地で止めます。

```shiki
import std.numeric as num
import std.plot as plot

// State [x, y, vx, vy] with quadratic air drag k |v| v (k = 0.02 1/m).
fn flight(t: F64, s: Array[F64]) -> Array[F64] {
  let speed = (s[2] * s[2] + s[3] * s[3]).sqrt()
  [s[2], s[3], -0.02 * speed * s[2], -9.81 - 0.02 * speed * s[3]]
}

fn main() -> Result[Unit, String] effects { Console } {
  let ground = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[1] }, direction: num.Falling, terminal: true }
  let top = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[3] }, direction: num.Any, terminal: false }
  let v = 30.0 / 2.0.sqrt()
  let opts = num.OdeOptions { atol: 1.0e-10, rtol: 1.0e-10 }
  let sol = num.rk45_solve(flight, 0.0, 100.0, [0.0, 0.0, v, v], [ground, top], opts)?
  for e in sol.events {
    println(format("event {} at t = {:.4f} s: x = {:.3f} m, y = {:.3f} m", e.index, e.t, e.y[0], e.y[1]))
  }
  println(format("{} steps, terminated: {}", sol.steps, sol.terminated))
  // Sample the same flight every 0.25 s for a plot.
  let times = (0..<41).map(fn(i: Int) { 0.25 * i.to_f64() }).collect()
  let path = num.rk45_path(flight, times, [0.0, 0.0, v, v], [ground], opts)?
  let (t, height) = path.series(1)?
  let panel = plot.auto_panel("t", "y", [plot.line("height", ("s", t), ("m", height))], false, false)?
  println(format("{} points up to t = {:.4f} s", t.len(), t[t.len() - 1]))
  println(plot.svg("flight", [panel])?.starts_with("<svg"))
  Ok(())
}
```

```text title="実行結果"
event 1 at t = 1.5385 s: x = 23.823 m, y = 14.079 m
event 0 at t = 3.3652 s: x = 41.553 m, y = 0.000 m
67 steps, terminated: true
15 points up to t = 3.3652 s
true
```

| フィールド | 意味 |
| --- | --- |
| `t`、`y` | 出力時刻と各時刻の状態。`t[0]` は初期時刻。終了イベントが起きると、その根を最後の点として追加する |
| `events` | 時刻順の `OdeEvent`。`index` は `events` 引数での位置、`t` と `y` は根の時刻と状態 |
| `steps`、`terminated` | 受理した刻みの数と、終了イベントで止まったかどうか |

`sol.series(i)` は時刻と第 i 成分の組を返し、そのまま `plot.line` に渡せます。`plot` の 1 本の系列は 1〜262,144 点、1 つのパネルの系列は 128 本まで、図全体の JSON は 32 MiB までで、超えると `Err` になります。点の多い解は間引いてから渡してください。`sol.component(i)` は第 i 成分の列、`sol.event_times(k)` は k 番目のイベント関数の根の時刻です。1 つの刻みの中で g が 2 回符号を変えると検出できません。イベントの間隔が短い場合は許容誤差を厳しくしてください。刻みの選び方は `rk45` と異なり、最初の刻みを問題の尺度から推定し、各刻みで 0.2〜10 倍に調整します。保存する状態の値は合計 4,194,304 個まで、イベント関数は 64 個までです。

## エネルギーを保つ長時間積分

惑星の軌道や分子動力学のように、ハミルトン系を長時間積分すると、`rk4` や `rk45` ではエネルギーの誤差が時間とともに蓄積します。`verlet(accel, a, b, q0, v0, steps, every)` と `leapfrog(accel, a, b, q0, v0, steps, every)` はシンプレクティック積分法で、エネルギーの誤差が刻み幅の 2 乗程度で振動し、増え続けません。`accel(t, q)` は位置 q での加速度を返します。`verlet` は速度 Verlet 法（kick–drift–kick）で、1 刻みに加速度を 1 回評価します。`leapfrog` は drift–kick–drift 形式で、刻みの中点で加速度を評価します。いずれも 2 次精度で時間反転について対称です。

```shiki
import std.numeric as num

fn energy(q: F64, v: F64) -> F64 { 0.5 * v * v - q.cos() }

fn main() -> Result[Unit, String] effects { Console } {
  // Pendulum q'' = -sin q released at 2 rad. 10,000 steps of 0.1 s.
  let pendulum = fn(t: F64, q: Array[F64]) { [-q[0].sin()] }
  let sol = num.verlet(pendulum, 0.0, 1000.0, [2.0], [0.0], 10000, 1)?
  let e0 = energy(2.0, 0.0)
  let mut early = 0.0
  let mut late = 0.0
  for i in 0..<sol.t.len() {
    let error = (energy(sol.q[i][0], sol.v[i][0]) - e0).abs()
    if sol.t[i] <= 100.0 { early = early.max(error) }
    if sol.t[i] >= 900.0 { late = late.max(error) }
  }
  println(format("Verlet: max |E - E0| = {:.2e} (0-100 s), {:.2e} (900-1000 s)", early, late))
  // RK45 with a similar number of derivative evaluations drifts steadily.
  let f = fn(t: F64, s: Array[F64]) { [s[1], -s[0].sin()] }
  let rk = num.rk45_path(f, [0.0, 100.0, 1000.0], [2.0, 0.0], [], num.OdeOptions { atol: 1.0e-4, rtol: 1.0e-4 })?
  let drift = rk.y.iter().map(fn(s: Array[F64]) { (energy(s[0], s[1]) - e0).abs() }).collect()
  println(format("RK45:   |E - E0| = {:.2e} (100 s), {:.2e} (1000 s) in {} steps", drift[1], drift[2], rk.steps))
  Ok(())
}
```

```text title="実行結果"
Verlet: max |E - E0| = 2.71e-3 (0-100 s), 2.71e-3 (900-1000 s)
RK45:   |E - E0| = 2.56e-3 (100 s), 1.69e-2 (1000 s) in 1324 steps
```

`steps` は等間隔の刻みの数（1〜16,777,216）、`every` は何刻みごとに状態を記録するかです。最後の状態は常に記録します。戻り値の `SymplecticSolution` は `t`、位置 `q`、速度 `v`、`steps` を持ちます。`position(i)` と `velocity(i)` は時刻との組、`phase(i)` は位相図用の位置と速度の組を返します。保存する値は合計 4,194,304 個までです。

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

収束しなければ `Err` を返します。反復の上限に達したときは `fit did not converge within 200 iterations`、上限の前に、減衰を強めながら試したどのステップでも残差が減らなくなったときは `fit did not converge: no step reduces the residuals after 19 iterations` のように、止まった理由を示します。後者では上限を増やしても結果は変わりません。開始値、`sigma` の極端な差、モデルの不連続を見直してください。

`curve_fit_with(model, x, y, initial, options)` では範囲、固定するパラメーター、測定誤差を指定できます。`fit_options(count)` は範囲なし、全パラメーター可変、重み 1 の設定を返します。変える項目だけを書き、残りは [`..base`](../data/#一部のフィールドだけ変えた値を作る) で既定値から写せます。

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
    ..base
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

## 評価に時間がかかる関数を最小化する

`std.optimize` の `lbfgsb` は純粋な関数だけを受け取ります。目的関数が外部プログラムや通信、測定になる場合は `lbfgsb_with_value_and_grad` を使います。コールバックは値と勾配を同時に返し、どのエフェクトも使えます。値と勾配のために同じ点を 2 回評価することはありません。

```shiki
import std.optimize as opt

fn energy(x: Array[F64]) -> Result[(F64, Array[F64]), String] effects { Console } {
  println(format("x = {:.4f}", x[0]))
  let d = x[0] - 2.0
  Ok((d * d * d * d + d * d, [4.0 * d * d * d + 2.0 * d]))
}

fn main() -> Result[Unit, String] effects { Console } {
  let opts = opt.LbfgsbOptions.try_from(1e-6, 3, 10)?
  let r = opt.lbfgsb_with_value_and_grad(energy, [0.5], [0.0], [5.0], opts)?
  println((r.converged(), r.stop_reason))
  println(format("x = {:.4f}, value = {:.4f}, {} evaluations", r.x[0], r.value, r.evaluations))
  Ok(())
}
```

```text title="実行結果"
x = 0.5000
x = 5.0000
x = 4.6250
x = 2.5625
x = 2.3559
x = 2.1608
(false, Some("max_iter reached"))
x = 2.1608, value = 0.0265, 6 evaluations
```

`max_iter` に達しても `Err` にはならず、最後に受け入れた点が返ります。受け入れた点の中では最も値の低い点です。値の減り方が足りずに退けた点が、それより低い値だったことはあります。`converged()` と `stop_reason` を必ず確かめてください。コールバックが途中で `Err` や長さの違う勾配を返したときも同じです。最初の評価の失敗は `Err` になります。計算できない点では、値に NaN を返すと刻みを縮めて続けます。

### 1 回ずつ評価して途中で保存する

`await` を使う場合や途中の状態を保存する場合は、評価を自分で行います。`lbfgsb_start` で状態を作り、`state.point()` の値と勾配を `lbfgsb_advance` に渡します。次の例は、評価のたびに状態を JSON にして読み戻します。

```shiki
import std.optimize as opt

async fn measure(x: Array[F64]) -> Result[(F64, Array[F64]), String] effects { Async, Clock } {
  await Task.sleep(1)
  let a = 1.0 - x[0]
  let b = x[1] - x[0] * x[0]
  Ok((a * a + 100.0 * b * b, [-2.0 * a - 400.0 * x[0] * b, 200.0 * b]))
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let mut state = opt.lbfgsb_start([-1.2, 1.0], [-2.0, -2.0], [2.0, 2.0], opt.default_lbfgsb_options())?
  while true {
    let (value, grad) = await measure(state.point())?
    match opt.lbfgsb_advance(state, value, grad)? {
      opt.LbfgsbStep.Evaluate(_, next) => {
        let saved = Json.encode(next.save())?
        let snap: opt.LbfgsbSnapshot = Json.decode(saved)?
        state = opt.lbfgsb_restore(snap)?
      },
      opt.LbfgsbStep.Converged(r) => {
        println(format("converged at ({:.5f}, {:.5f})", r.x[0], r.x[1]))
        return Ok(())
      },
      opt.LbfgsbStep.Stopped(r, reason) => {
        println((reason, r.x, r.value))
        return Ok(())
      },
    }
  }
  Ok(())
}
```

```text title="実行結果"
converged at (1.00000, 1.00000)
```

保存した状態から再開した結果は、続けて実行した結果とビット単位で一致します。`Json.encode` の文字列をファイルに書けば、別の日に再開できます。評価に失敗したら、同じ `state` で評価をやり直せます。打ち切るときは `state.stop(理由)` で最後の解を取り出します。

| 関数 | 変数の上限 | 未収束のとき |
| --- | ---: | --- |
| `bfgs` | 128 | `Err` |
| `lbfgsb`、`lbfgsb_with_grad` | 65,536 | `Err` |
| `lbfgsb_with_value_and_grad`、`lbfgsb_advance` | 65,536 | 最後の解と理由 |
| `minimize_constrained` | 4,096 | `Err` |

インタプリタとネイティブの実行ファイルは同じ点を同じ順に評価します。評価回数の規則と上限の根拠は [ADR 0374](https://github.com/ks250206/shiki-lang/blob/main/specification/0374-optimize-stateful-step.md) にあります。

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

`std` は、`1e-200` や `1e200` のように 2 乗が `F64` の範囲を外れる標本でも計算できます。平均に比べてばらつきが小さい標本では、最後の平均からの差を取り直して桁落ちを防ぎます。`normal_cdf` は負の側でも相対誤差が小さく、`normal_cdf(-9.0)` は約 `1.1286e-19` です。逐次集計の `OnlineStats` は偏差の 2 乗和を持つため、`std` で扱えるのは 2 乗和が `F64` に収まる標本だけです。

