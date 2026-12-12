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

## 複数の特徴量で学習する

[重回帰と多クラス分類を試す](../../playground/?example=multivariate)か、`shiki run examples/multivariate.shiki` を実行します。出力は `Ok((2, [0, 1, 2]))` です。各行を 1 標本、各列を 1 特徴量として、訓練データから列別に平均と標準偏差を求めます。予測には元の尺度で値を渡します。

```shiki
import std.ml as ml
fn example() -> Result[Int, String] {
  let rows = [[-2.0, -1.0], [2.0, -1.0], [0.0, 2.0]]
  let model = ml.fit_softmax(rows, [0, 1, 2], 3, 0.4, 20)?
  ml.classify(model, [0.0, 4.0])
}
fn main() effects { Console } { println(example()) }
```

```text title="実行結果"
Ok(2)
```

- `ml.fit_linear(rows, y, rate, steps)` は切片を含む重回帰を平均二乗誤差で学習します。`ml.predict_linear(model, row)` で予測します。
- `ml.fit_softmax(rows, labels, classes, rate, steps)` は交差エントロピーを最小化します。0 からクラス数未満の整数をラベルに使い、全クラスを訓練に含めてください。`ml.probabilities` はクラス番号順の確率、`ml.classify` は最大確率のクラス番号を返します。同率なら最小の番号を選びます。
- どちらも自動微分で勾配を求めます。学習率は有限の正数、反復回数は 1〜10,000 です。列数の不一致、定数列、非有限の値、微分の記録上限超過は `Err` です。学習率が大きすぎると収束しない場合があります。

## 解法を選んで交差検証する

`fit_linear_qr(rows, y)` は標準化した特徴量に切片の列を足し、Householder QR 分解で最小二乗問題を解きます。学習率の調整が不要です。列が一次従属の場合や、切片を含む計画行列が 65,536 要素を超える場合は `Err` です。

`fit_linear_tol` と `fit_softmax_tol` は、既存の勾配降下版の末尾に許容誤差を追加した関数です。正の値を渡すと、各勾配の絶対値がすべてその値以下になった時点で学習を終えます。0 なら指定回数まで実行します。

- `cross_validate_linear(rows, y, k, seed)` は折りごとに訓練行だけを使って標準化と QR 分解を行います。結果の `predictions` は元の行順で、`mae` と `rmse` は全検証行で計算します。
- `cross_validate_softmax(rows, labels, classes, k, seed, rate, steps)` はクラスごとに検証行を均等に振り分け、行順の `predictions` と正解率 `accuracy` を返します。各クラスに 2 行以上が必要です。
