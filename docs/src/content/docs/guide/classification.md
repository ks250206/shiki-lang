---
title: 回帰と交差検証
description: 訓練用のデータだけで標準化し、未知のデータに対する二値分類の精度を調べます。
---

[Playground で実行](../../playground/?example=classification)すると、`examples/classification.shiki` が 12 点で線形回帰と二値分類を試します。

## 検証用データを先に分ける

`ml.split(12, 3, 42)` はシード 42 で順番を混ぜ、訓練 9 件と検証 3 件の添字を返します。`ml.select` で同じ添字を特徴量と正解の両方に使います。入力は 1 特徴量です。

```shiki
import std.ml as ml
fn main() effects { Console } {
  let x = [1.0, 3.0, 10000.0]
  match ml.scaler([x[0], x[1]]) {
    Ok(s) => println((s.mean, s.scale, ml.transform(s, x[2]))),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
(2, 1, 9998)
```

最後の 1 件は訓練に使いません。したがって、外れ値 10000 は平均 2、母標準偏差 1 に影響しません。訓練値がすべて同じときは標準化できず `Err` になります。

## 予測を評価する

- `ml.linear(x, y)` は標準化した 1 変数の最小二乗解を求めます。`ml.predict(model, x)` には元の尺度の値を渡します。
- `ml.logistic(x, y, rate, steps)` は 0 と 1 を正解とし、交差エントロピーを[自動微分](../autodiff/)して更新します。`ml.probability` はクラス 1 の確率を返します。
- `ml.cross_validate(x, y, 3, 42, 0.4, 40)` は 3 分割し、訓練部分だけで標準化と学習をやり直します。各点の検証時の予測を集め、確率 0.5 以上を 1 と判定します。独自モデルの分割には `ml.fold`、指標には `ml.scores` を使えます。

正解率、適合率、再現率、F1 を返します。分母が 0 の指標は 0 と定義しています。例では符号を当てる単純な課題で、正解率と F1 は両方 1 です。
