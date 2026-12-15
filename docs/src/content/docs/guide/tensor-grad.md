---
title: 行列積の勾配を求める
description: 損失を小さくする方向を調べます。重みの再利用や、CPU と WebGPU の精度の違いも確認します。
---

[Playground](../../playground/?example=tensor-grad) で「行列積を微分する」を選ぶか、`shiki run examples/tensor_grad.shiki` を実行します。

## バイアスを加え、二乗して平均する

`p` は 2 行 3 列です。3 行 2 列の行列を右から掛け、各行に同じバイアスを足します。

```shiki
fn loss(p: Tensor[F32, 2, 3]) -> F64 {
  let b = Tensor[F32, 3, 2]([1.0, 0.0, 0.0, 1.0, 1.0, 2.0])
  let bias = Tensor[F32, 2]([1.0, -1.0])
  let x = p.matmul(b).add_bias(bias)
  (x * x).mean()
}
fn main() effects { Console } {
  let p = Tensor[F32, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
  match p.value_and_grad(loss) {
    Ok(pair) => { println(pair.0);
      println(pair.1.data())
    },
    Err(e) => println(e),
  }
  println([1.0, 2.0, 3.0, 4.0].grad(fn(a: Array[F64]) {
        let x = Tensor[F32, 2, 2](a)
        x.matmul(x.transpose()).sum()
      }))
}
```

最初の計算で `x` の 4 要素は 5、7、11、16 です。二乗の平均は **112.75**。この平均を各要素で微分すると `x / 2` なので、例えば `p` の左上を少し増やせば、その増分の約 2.5 倍だけ損失が増えます。

```text
112.75
[2.5, 3.5, 9.5, 5.5, 8, 21.5]
Ok([8, 12, 8, 12])
```

最後の式は同じ行列を左右から使う例です。配列とテンソルを行き来しても両方の寄与が加算されます。`x.transpose()` を `x.stop_gradient().transpose()` に替え、結果が半分になることを確認してください。

## 行ごとの確率と最大値を求める

`softmax()` は最後の軸に沿って、各要素の指数をその総和で割ります。指数を取る前に各行の最大値を引くので、次のような大きな値でも計算できます。

```shiki
fn main() effects { Console } {
  let x = Tensor[F64, 2, 2]([1000.0, 1000.0, -900.0, -900.0])
  let p = x.softmax()
  println(p.data())
  println(p.row_sum().data())
  println(x.row_max().data())
  println(x.max())
}
```

```text title="実行結果"
[0.5, 0.5, 0.5, 0.5]
[1, 1]
[1000, -900]
1000
```

`row_sum()`、`row_mean()`、`row_max()` は行列から各行の値を集め、入力と同じ精度で長さが行数のベクトルを返します。`sum()`、`mean()`、`max()` は全要素から 1 個の `F64` を返します。最大値が複数なら、勾配はその要素に等分します。ベクトルの `softmax()` は全要素を 1 組として処理します。

## 学習に使うとき

- `grad` は呼び出すたび勾配を初期化します。勾配の形状と精度は入力と同じです。[スカラーの勾配](../autodiff/) と同じく、純粋な関数だけを渡せます。
- テンソルと `F64` のスカラーは `t * 2.0`、`t + 1.0`、`t - 0.5`、`t / 4.0` のように要素ごとに計算でき、勾配も伝わります。勾配降下の更新は `p - g * 0.1` と書けます。スカラーを左に置けるのは順序によらない `2.0 * t` と `1.0 + t` だけです。`1.0 - t` は `t * -1.0 + 1.0` と書きます。結果の精度はテンソルと同じです。要素ごとに任意の関数を適用する `map` はまだありません。
- `add_bias` のベクトル長は列数、精度は入力と一致させます。`relu()` の 0 以下の勾配は 0 です。`tanh()`、`exp()`、`sqrt()` も要素ごとに使えます。0 での `sqrt()` の微分は `Err` です。微分対象を使う `solve`、`least_squares`、CSV 出力は `Err` です。
- GPU 付きビルドでは `cargo run --features gpu -- run examples/tensor_grad.shiki --target gpu` で比較できます。行列積とその逆伝播は GPU で宣言した精度、CPU で F64 を使って累積します。F64 の GPU 演算にはネイティブの `SHADER_F64` 対応が必要です。四則演算・活性化・縮約・ソフトマックスとその逆伝播は GPU で計算します。バイアス、転置、同じ入力に戻る複数の勾配の加算はホストで行います。
