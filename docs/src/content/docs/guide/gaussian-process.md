---
title: ガウス過程回帰とベイズ最適化
description: std.gp で少数の測定点から関数とその不確かさを推定し、評価回数の少ない最適化を行います。std.linalg の Cholesky 分解を再利用する方法も扱います。
---

測定や数値計算の 1 回が高価なとき、これまでの結果から「次にどこを調べるか」を決めると評価回数を減らせます。`std.gp` はガウス過程（GP）回帰、獲得関数、範囲付きのベイズ最適化を純粋な Shiki で提供します。外部ライブラリやホストの機能は使わず、インタプリタ・ネイティブ・WebAssembly で同じ結果になります。

## 分解を一度だけ計算する

`linalg.cholesky(a)` は対称正定値行列を A = LLᵀ に分解します。`linalg.cholesky_solve(l, b)` はこの L を再利用して Ax = b を O(n²) で解きます。右辺が変わるたびに分解し直す必要はありません。

```shiki
import std.linalg

fn main() -> Result[Unit, String] effects { Console } {
  let a = linalg.from_rows([[4.0, 2.0], [2.0, 3.0]])?
  let l = linalg.cholesky(a)?
  for b in [[8.0, 7.0], [2.0, 0.0]] {
    println(linalg.cholesky_solve(l, b)?)
  }
  let y = linalg.solve_lower(l, [8.0, 7.0])?
  println(linalg.solve_upper(l.transpose()?, y)?)
  println(l.row(1))
  Ok(())
}
```

```text title="実行結果"
[1.25, 1.4999999999999998]
[0.75, -0.49999999999999994]
[1.25, 1.4999999999999998]
Some([1, 1.4142135623730951])
```

`solve_lower(l, b)` は前進代入、`solve_upper(u, b)` は後退代入です。それぞれ対角を含む下三角・上三角だけを読むので、`cholesky` の結果や `lu(a)` の `l`・`u` をそのまま渡せます。対角に 0 があれば `Err("matrix is singular")`、正方でない行列や長さの違う右辺も `Err` です。`row(i)`・`col(j)` は範囲外なら `None` を返し、`to_flat()` は行優先の全成分を返します。

## 測定点の間を推定する

`gp.fit(x, y, kernel, noise)` は N 個の点 x（各 D 次元）と値 y から GP を作ります。事前平均は y の平均です。学習時に K + noise·I を一度だけ Cholesky 分解し、α = (LLᵀ)⁻¹(y − 平均) を保存するので、`gp.predict(model, x)` は 1 点あたり O(N²) で事後平均と分散を返します。

```shiki
import std.gp

fn main() -> Result[Unit, String] effects { Console } {
  let xs = [[0.0], [1.0], [2.0], [3.0], [4.0]]
  let ys = [0.0, 0.84, 0.91, 0.14, -0.76]
  let model = gp.fit(xs, ys, gp.rbf(1.0, 1.0)?, 0.0)?
  for t in [1.0, 1.5, 6.0] {
    let (mean, variance) = gp.predict(model, [t])?
    println(format("x = {:.1f}  mean {:.3f}  sd {:.3f}", t, mean, variance.sqrt()))
  }
  let tuned = gp.optimize_hyperparameters(xs, ys, gp.rbf(1.0, 1.0)?, 0.0)?
  println(format("length {:.3f}  variance {:.3f}", tuned.kernel.length_scale, tuned.kernel.variance))
  println(format("log likelihood {:.3f} -> {:.3f}", model.log_marginal_likelihood(), tuned.log_marginal_likelihood))
  Ok(())
}
```

```text title="実行結果"
x = 1.0  mean 0.840  sd 0.000
x = 1.5  mean 1.009  sd 0.090
x = 6.0  mean 0.043  sd 0.984
length 2.084  variance 1.525
log likelihood -4.484 -> -2.540
```

雑音 0 で当てはめると、事後平均は測定点を通り、分散はそこでほぼ 0 になります。測定点から離れると平均は事前平均に戻り、分散はカーネルの分散に近づきます。`predict` が返す分散は潜在関数の分散です。新しい測定値のばらつきを見積もるときは `model.noise()` を足してください。

カーネルは `gp.rbf`（二乗指数）、`gp.matern32`、`gp.matern52` です。長さスケールと分散は正の有限値、雑音は 0 以上の有限値です。数値的に安定させるため、対角には常に分散の 1e-10 倍（最小 1e-300）のジッターを加え、分解できないか重みや尤度が有限にならなければ 100 倍ずつ（最大で分散の 1e-2 倍まで）増やします。`model.noise()` は実際に加えた値を返します。

`gp.optimize_hyperparameters` は対数周辺尤度を最大にする長さスケールと分散を探します。雑音に正の初期値を渡した場合は雑音も調整し、0 なら雑音なしのままです。探索は対数スケールの座標探索で、初期値の長さスケールとその 0.1 倍・10 倍の 3 点から始めます。結果の尤度が初期値より下がることはありません。`gp.fit_tuned` は調整と当てはめを続けて行います。

## 次に調べる点を選ぶ

獲得関数は最小化を前提とし、値が大きいほど有望な点です。`best` はこれまでの最小値、`xi` は求める改善幅です。

| 関数 | 値 |
| --- | --- |
| `expected_improvement(mean, variance, best, xi)` | 改善量 max(best − xi − f, 0) の期待値 |
| `probability_of_improvement(mean, variance, best, xi)` | f < best − xi となる確率 |
| `upper_confidence_bound(mean, variance, kappa)` | kappa × 標準偏差 − 平均（下側信頼限界の符号を反転） |

```shiki
import std.gp

fn main() -> Result[Unit, String] effects { Console } {
  // Posterior mean 0.2 and variance 0.25 against the best value 0.0.
  println(format("{:.4f}", gp.expected_improvement(0.2, 0.25, 0.0, 0.0)?))
  println(format("{:.4f}", gp.probability_of_improvement(0.2, 0.25, 0.0, 0.0)?))
  println(format("{:.4f}", gp.upper_confidence_bound(0.2, 0.25, 2.0)?))
  Ok(())
}
```

```text title="実行結果"
0.1152
0.3446
0.8000
```

正規分布の累積分布関数は相補誤差関数の連分数で計算し、裾の確率も相対誤差 1e-12 以下で求めます。分散が 0 なら EI は改善量、PI は 0 か 1 です。

## 評価回数を抑えて最小値を探す

`gp.minimize(f, bounds, options)` は各次元の範囲 `(下限, 上限)` の中で `f` を最小化します。最初にシードから決まるラテン超方格の点を評価し、その後は各回で GP を当てはめ、獲得関数が最大の点を 1 つ評価します。次の例は Forrester 関数の最小値 −6.0207（x = 0.7572）を 15 回の評価で見つけます。

```shiki
import std.gp

fn forrester(x: Array[F64]) -> F64 {
  let t = 6.0 * x[0] - 2.0
  t * t * (12.0 * x[0] - 4.0).sin()
}

fn main() -> Result[Unit, String] effects { Console } {
  let opts = gp.bayes_options(5, 15, gp.ExpectedImprovement, 4)?
  let result = gp.minimize(forrester, [(0.0, 1.0)], opts)?
  println(format("x = {:.4f}  f = {:.4f}  ({} evaluations)", result.best_x[0], result.best_y, result.evaluations))
  Ok(())
}
```

```text title="実行結果"
x = 0.7572  f = -6.0207  (15 evaluations)
```

結果の `best_x`・`best_y` は評価した中で最良の点、`history_x`・`history_y` は評価した順の全記録です。内部では入力を単位超立方体に、出力を平均 0・標準偏差 1 に変換し、各回の前にハイパーパラメーターを最尤推定します。獲得関数は乱数の候補点と現在の最良点の近くの候補点で評価し、上位 3 点を座標探索で改善します。

`gp.default_bayes_options(seed)` は初期点 8、評価 30 回、EI、Matern 5/2（長さスケール 0.2）、雑音 1e-6、候補 512 点です。`gp.bayes_options(initial, evaluations, acquisition, seed)` は評価回数と獲得関数だけを変えます。PI は改善幅 0 だと最良点の隣ばかりを調べるため `xi = 0.01`、EI と UCB は `xi = 0`（UCB の `kappa = 2`）です。すべての設定は `gp.BayesOptions.try_from` で指定できます。

同じシードと目的関数なら結果は毎回同じです。目的関数が非有限の値を返すと `Err` になります。学習点は 256 点まで、次元は 32 まで、評価回数は 256 回までです。1 回の当てはめは O(N³)、候補 1 点の評価は O(N²) なので、目的関数が安価な場合は `std.optimize` の差分進化などのほうが速く終わります。
