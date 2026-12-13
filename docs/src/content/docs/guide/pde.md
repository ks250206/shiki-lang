---
title: 疎行列と偏微分方程式
description: 実行時に決まる格子で熱の拡散とポアソン方程式を解き、移流と非線形の項を陽的に進めます。
---

## 熱の拡散とポアソン方程式を解く

長さ 1 の棒を 32 個のセルに分け、両端の温度を 0 に保ちます。初期温度が `sin(πx)`、拡散係数が 1 なら、時刻 t の温度は `exp(−π²t) sin(πx)` です。次の例では Crank–Nicolson 法で時刻 0.05 まで進め、中央付近のセルの絶対誤差を出します。

後半は単位正方形で `−Δu = f` を解きます。四辺で値を 0 に固定し、解析解が `sin(πx) sin(πy)` になるように右辺を作ります。

```shiki title="examples/pde/main.shiki"
import std.pde as pde
import std.sparse as sp

fn main() -> Result[Unit, String] effects { Console } {
  let n = 32
  let h = 1.0 / n.to_f64()
  let zero = pde.Dirichlet(0.0)
  let pi = 3.141592653589793
  let wave = (0..<n).map(fn(i: Int) { (pi * (i.to_f64() + 0.5) * h).sin() }).collect()

  // u_t = u_xx, t = 0.05
  let line = pde.laplacian1d(n, h, [zero, zero])?
  let u = pde.crank_nicolson_steps(line, wave, 1.0, 0.05 / n.to_f64(), n, 1.0e-12, n, sp.IC0)?
  let mid = n / 2
  println((u[mid] - wave[mid] * (-pi * pi * 0.05).exp()).abs())

  // -Δu = 2π² sin(πx) sin(πy)
  let g = pde.grid2d(n, n, h, h)?
  let square = pde.laplacian2d(g, [zero, zero, zero, zero])?
  let f = pde.sample2d(g, fn(x: F64, y: F64) {
    2.0 * pi * pi * (pi * x).sin() * (pi * y).sin()
  })?
  let sol = pde.poisson(square, f, 1.0e-11, n * n, sp.Jacobi)?
  let center = pde.index2d(g, mid, mid)?
  println((sol.x[center] - wave[mid] * wave[mid]).abs())
  Ok(())
}
```

1 行目は約 0.000236、2 行目は約 0.000802 です。解析解との誤差には格子幅や時間刻みの影響があります。`sol.relative_residual` が示すのは、離散化した連立方程式をどの精度で解いたかです。

### 境界条件とセルの番号

セルの中心を `x = (i + 0.5) hx` に置きます。長さ 1 を n 分割するときの幅は `1.0 / n.to_f64()` です。`grid2d(nx, ny, hx, hy)` と `grid3d(nx, ny, nz, hx, hy, hz)` は軸ごとにセル数と幅を検査します。`index2d(g, x, y)` と `index3d(g, x, y, z)` は、0 から始まり x が最も速く変化する添字を返します。3 次元では `x + nx * (y + ny * z)` です。座標から初期値や右辺を作るときは、`sample2d(g, f)` または `sample3d(g, f)` が各セル中心の実座標を関数 f に渡し、この順で値を並べます。

`laplacian1d(n, h, faces)`、`laplacian2d(grid, faces)`、`laplacian3d(grid, faces)` に各面の条件を x 下端、x 上端、y 下端、y 上端、z 下端、z 上端の順で渡します。1 次元では先頭 2 面、2 次元では 4 面を使います。

| 条件 | 面の値と外側の仮想セル |
| --- | --- |
| `Dirichlet(g)` | 面の値を g に固定し、仮想セルを `2g − u` とします。 |
| `Neumann(q)` | 外向き法線微分を q に固定し、仮想セルを `u + hq` とします。左端で傾き 1 なら q は −1 です。 |
| `Periodic` | 反対側のセルにつなぎます。同じ軸の両端に指定します。 |

演算子を `op` とすると、負のラプラシアンは `K u − c` です。`K = op.matrix` は CSR 形式の疎行列、`c = op.load` は境界条件の寄与です。`poisson(op, f, tol, max_iter, pc)` は `K u = f + c` を解きます。全境界がノイマンまたは周期条件なら、右辺の平均が 0 の場合に平均 0 の解を返します。条件を満たさない場合は `Err` です。

### 拡散の時間刻みを決める

`u_t = k Δu` で拡散係数 k と時間刻み dt を一定に保ちます。どちらも最後の場を `Result[Array[F64], String]` で返します。1 ステップずつ観測するには `steps` を 1 にします。

- `explicit_steps(op, u, k, dt, steps)` は陽的 Euler 法です。安全側の条件として、K の各行の絶対値和に `k dt` を掛けた値が 2 を超える場合は `Err` を返します。1 次元では `k dt / h² ≤ 1/2` が目安です。
- `crank_nicolson_steps(op, u, k, dt, steps, tol, max_iter, pc)` は `(I + r K) u次 = (I − r K) u現在 + 2r c` を解きます。`r = k dt / 2` として、左辺と前処理を全ステップで再利用します。時間刻みを大きくすると時間方向の誤差も増えます。

## 移流と非線形の項を陽的に進める

行列を組み立てない関数は、格子の値の配列を受け取り、同じ大きさの配列を返します。境界の面の順と仮想セルは `laplacian2d` と同じです。

- `laplace2d(g, u, faces)` と `laplace1d(u, h, faces)` は 5 点（1 次元では 3 点）のラプラシアン `Δu` です。`laplacian2d` の演算子では `−(K u − c)` にあたります。
- `advect_upwind2d(g, u, vx, vy, faces)` と `advect_upwind1d(u, c, h, faces)` は、セルごとの速度で `−(vx ∂u/∂x + vy ∂u/∂y)` を一次風上差分で近似します。`upwind_dt(g, vx, vy, courant)` は安定な時間刻み `courant / max(|vx|/hx + |vy|/hy)` を返します。
- `neighbor2d(g, u, dx, dy, faces)` は隣のセルの値を、境界の外では仮想セルの値を並べます。独自の差分を書くときに使えます。
- `euler_steps(u, dt, steps, rhs)`、`ssprk2_steps`、`ssprk3_steps` は `du/dt = rhs(u)` を前進 Euler 法、2 段と 3 段の強安定性保存 Runge–Kutta 法で進めます。`rhs` は `fn(Array[F64]) -> Result[Array[F64], String]` です。各段で大きさが変わった場合、値が有限でなくなった場合、`rhs` が `Err` を返した場合は `Err` を返します。

次の例は周期境界の正方形で、x 方向の流れ、拡散、ロジスティック増殖 `u (1 − u)` を 3 段の Runge–Kutta 法で 0.5 の時間だけ進めます。山は x = 0.25 から 0.75 付近に移ります。

```shiki
import std.pde as pde

// 移流・拡散とロジスティック増殖 u (1 − u) の和
fn rate(g: pde.Grid2D, u: Array[F64], vx: Array[F64], vy: Array[F64], k: F64) -> Result[Array[F64], String] {
  let t = pde.Periodic
  let flow = g.advect_upwind(u, vx, vy, [t, t, t, t])?
  let spread = g.laplace(u, [t, t, t, t])?
  Ok(flow.add_scaled(k, spread).add(u.sub(u.mul(u))))
}

fn main() -> Result[Unit, String] effects { Console } {
  let n = 32
  let h = 1.0 / n.to_f64()
  let g = pde.grid2d(n, n, h, h)?
  let u0 = g.sample(fn(x: F64, y: F64) {
    let r2 = (x - 0.25) * (x - 0.25) + (y - 0.5) * (y - 0.5)
    0.5 * (-r2 / 0.01).exp()
  })?
  let vx = g.sample(fn(x: F64, y: F64) { 1.0 })?
  let vy = g.sample(fn(x: F64, y: F64) { 0.0 })?
  let dt = pde.upwind_dt(g, vx, vy, 0.5)?
  let u = pde.ssprk3_steps(u0, dt, 32, fn(v: Array[F64]) { rate(g, v, vx, vy, 0.002) })?
  let mut peak = 0
  for i in 0..<u.len() {
    if u[i] > u[peak] { peak = i }
  }
  println(format("dt {:.4f}, total {:.4f} -> {:.4f}", dt, u0.iter().sum() * h * h, u.iter().sum() * h * h))
  println(format("peak {:.3f} at x = {:.3f}", u[peak], (peak % n).to_f64() * h + 0.5 * h))
  Ok(())
}
```

```text title="実行結果"
dt 0.0156, total 0.0157 -> 0.0237
peak 0.283 at x = 0.734
```

クロージャーの中では `?` を使えないので、`Result` を返す処理は名前付きの関数にまとめ、クロージャーから呼び出します。配列の一括演算（`add_scaled`、`stencil2d` など）は [配列とイテレータ](../../next/arrays/) を参照してください。

## 行列の性質から解法を選ぶ

実行時に形状が決まる密行列は [std.numpy の NDArray](../data-science/) で表します。`np.solve(a, b)` は正方行列、`np.least_squares(a, b)` は行数が列数以上で列が一次独立な行列に使います。どちらも列ピボット付き QR 分解で解きます。係数が `[m,n]`、右辺が `[m]` または `[m,k]` なら、解は `[n]` または `[n,k]` です。転置やスライスしたビューも渡せます。

```shiki
import std.numpy as np
import std.sparse as sp

fn main() -> Result[Unit, String] {
  let b = [1.0, 0.0, 1.0]
  let dense = np.array([2.0, -1.0, 0.0, -1.0, 2.0, -1.0, 0.0, -1.0, 2.0], [3, 3])?
  let x = np.solve(dense, np.array(b, [3])?)?
  let check = np.values(np.matmul(dense, x)?)
  let a = sp.coo(3, 3, [0, 0, 1, 1, 1, 2, 2], [0, 1, 0, 1, 2, 1, 2],
                 [2.0, -1.0, -1.0, 2.0, -1.0, -1.0, 2.0])?
  let sol = sp.cg(a, b, 1.0e-12, 20, sp.IC0)?
  let narrow = sp.tridiagonal([-1.0, -1.0], [2.0, 2.0, 2.0], [-1.0, -1.0], b)?
  for i in 0..<3 {
    assert (check[i] - b[i]).abs() < 1.0e-12
    assert (sol.x[i] - narrow[i]).abs() < 1.0e-12
  }
  Ok(())
}
```

**帯行列**では、三重対角なら `sp.tridiagonal(下対角, 主対角, 上対角, b)` に長さ n−1、n、n−1 の配列を渡して Thomas 法で解きます。一般の `sp.banded(lower, upper, bands, b)` は 1 行に `lower + upper + 1` 要素を使い、行 i の列 j を行内の `lower + j − i` 番目に置きます。範囲外の列は 0 で埋めます。両方とも行交換は行いません。ピボットが 0 または行内の他の係数に比べて小さすぎる場合は `Err` です。

**疎行列**では、`sp.coo(rows, cols, 行番号, 列番号, 値)` または `sp.csr(rows, cols, 行の開始位置, 列番号, 値)` を使います。添字は 0 始まりです。CSR の開始位置は末尾を含めて `rows + 1` 個で、最後は値の個数です。どちらも同じ座標の値を加算し、0 を除き、各行を列番号順に並べた `sp.CSR` を返します。`sp.mul(a, x)` は行列ベクトル積です。

- 対称正定値なら `sp.cg(a, b, tol, max_iter, pc)`、非対称なら `sp.bicgstab(a, b, tol, max_iter, pc)` を使います。前処理は `sp.Identity`（なし）、`sp.Jacobi`（対角）、`sp.IC0`（元の非零位置だけを使う不完全コレスキー分解）です。IC(0) は対称行列で正のピボットを得られる場合に使います。
- 返り値の `x` が解、`iterations` が反復回数、`relative_residual` が元の行列で計算し直した `‖b − A x‖₂ / ‖b‖₂` です。右辺が 0 なら解と残差は 0 です。`0 < tol < 1` を指定します。反復上限に達しても許容値を満たさない場合や、反復を継続できない場合は `Err` です。

## 規模と収束の確認

CPU 上の F64 を使い、インタプリタ、ネイティブ、WASI で実行できます。密配列は 65,536 要素まで、疎行列は各辺 262,144、入力の非零要素は 2,097,152 個までです。格子は 1,048,576 セル（1024 × 1024）まで作れます。行列を組み立てる `laplacian1d`、`laplacian2d`、`laplacian3d` は 262,144 セル（512 × 512、64³）までです。反復数とステップ数にはそれぞれ 100 万の上限があり、行数と非零要素数の和に実行回数を掛けた値も 10 億以内に制限します。陽的な時間発展の関数では、ステップ数とセル数の積を 10 億以内に制限します。

`cargo test -p shiki-interpreter --test pde -- --nocapture` で全セルの最大絶対誤差を確認できます。格子幅を半分にしたとき、1 次元拡散では陽解法の時間刻みを 1/4、Crank–Nicolson 法では 1/2 にします。これらと 2 次元ポアソン問題の誤差はそれぞれ約 1/4 になります。

実行時間を測るときはビルドを先に済ませます。次の例は 201 セルでの陽解法 5,000 ステップと、101 × 101 セルでの一様な熱源に対するヤコビ前処理付き CG 法です。格子の組み立ても測定に含みます。

```sh
shiki build examples/pde/diffusion.shiki --target native -o diffusion
shiki build examples/pde/poisson.shiki --target native -o poisson
time ./diffusion
time ./poisson
```
