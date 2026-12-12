---
title: 2 層のネットワークで XOR を学習する
description: 全結合、tanh、Adam で学習し、重みを JSON に保存して同じ予測を再現します。
---

[Playground で実行](../../playground/?example=neural)すると、平均二乗誤差が **1.30915 から 0.00002** に下がります。入力の 2 個の符号が異なれば 1、同じなら −1 が正解です。

## 全結合層を組み立てる

`examples/neural/xor.shiki` は 4 件をまとめて処理します。最初の行列積とバイアス加算で入力 2 個を隠れ層の 2 個に写し、`tanh()` を通します。次の行列積とバイアスで出力を 1 個にします。[行列積の微分](../tensor-grad/) で求める勾配は 9 個です。

1. `nn.uniform(42, 9)` の値を 2 倍し、1 を引いて初期化します。シードは 1 から 2147483646 です。
2. `nn.adam(p)` で状態を作り、`state.weights.grad(loss)?` と `nn.step(state, g, 0.08)?` を 100 回繰り返します。Adam の係数は 0.9 と 0.999、安定化定数は 10⁻⁸ です。勾配は反復ごとに新しく計算します。
3. `nn.encode(w, [2, 2, 1])` は F64 の重みと各層の幅を保存します。`nn.decode` は精度、幅、要素数、有限性を検査します。上限はバイアスを含む 65,536 個です。Adam の内部状態は含みません。

## 1 件ずつ計算する場合

`nn.dense` には入力、行優先の重み、バイアスを渡します。学習時のドロップアウトは `Some(seed)`、推論は `None` です。学習時はステップごとにシードを変えます。XOR 例ではドロップアウトを使いません。

```shiki
import std.nn as nn
fn main() effects { Console } {
  let x = [2.0, 3.0]
  println(nn.dense(x, [1.0, 2.0, 3.0, 4.0], [-1.0, 1.0]))
  println(nn.dropout(x, 0.5, Some(42)))
  println(nn.dropout(x, 0.5, None))
  println(nn.mse(x, [1.0, 1.0]))
  println(nn.sgd(x, [1.0, -1.0], 0.5))
}
```

```text title="実行結果"
Ok([10, 17])
Ok([0, 6])
Ok([2, 3])
Ok(2.5)
Ok([1.5, 3.5])
```

## 予測が保存後も一致することを確認する

[開発版 CLI](../rc/) の展開先で、空の保存先を用意します。

```sh
mkdir weights
echo '{"read_root":"weights","create_root":"weights"}' > weights-policy.json
./shiki run examples/neural/checkpoint.shiki --policy weights-policy.json -- xor.json
```

再読込したモデルで同じ入力の予測が一致することを `assert` で検査し、約 −0.995、0.996、0.996、−0.997 が表示されます。既存のファイルには上書きできません。再実行する場合は新しい名前を指定します。

## Adam の係数と重み減衰を選ぶ

`nn.adam_with(p, 0.9, 0.999, 1.0e-8)?` は `nn.adam(p)` と同じ初期状態です。勾配とその二乗の移動平均に掛ける係数は各々 0 以上 1 未満、安定化定数は正にします。

`nn.adamw(p, 0.9, 0.999, 1.0e-8, 0.01)?` は勾配の移動平均に減衰分を混ぜず、各重みに `1 − 学習率 × 0.01` を掛けてから更新量を引きます。引数の末尾が減衰率です。学習率は `nn.step` ごとに変えられます。
