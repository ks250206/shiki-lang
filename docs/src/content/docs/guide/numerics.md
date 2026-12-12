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

積分と微分方程式の分割数は 1 から 65,536 の固定値です。必要な精度に対して刻みが十分小さいか、分割数を変えて検査してください。
