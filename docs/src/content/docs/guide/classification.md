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

最後の 1 件は訓練に使いません。したがって、外れ値 10000 は平均 2、母標準偏差 1 に影響しません。`ml.scaler` は訓練値がすべて同じときに `Err` になります。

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
- 学習率は有限の正数、反復回数は 1〜10,000 です。列数の不一致や非有限の値は `Err` です。学習率が大きすぎると収束しない場合があります。

### 値が一定の画素を含む場合

`ml.fit_softmax` は訓練中に全標本で値が同じ列を標準化後の 0 として扱います。例えば常に白い画像の隅に、人工的なノイズを加える必要はありません。警告として `model.constant_features` に該当する列番号を 0 始まりで返します。これらの列では尺度を 1、重みを 0 に保ち、分類器の JSON にも列番号を保存します。重回帰では定数列は引き続き `Err` です。

```shiki
import std.ml as ml
fn main() -> Result[Unit, String] effects { Console } {
  let rows = [[1.0, -1.0], [1.0, 1.0]]
  let model = ml.fit_softmax(rows, [0, 1], 2, 0.3, 5)?
  println(model.constant_features)
  println(ml.classify(model, [1.0, 2.0])?)
  Ok(())
}
```

```text title="実行結果"
[0]
1
```

入力が既定の 65,536 要素を超える場合は `ml.fit_softmax_with_limit(rows, labels, classes, rate, steps, limit)` で行数と列数の積の上限を最大 1,048,576 まで指定できます。28 × 28 の白黒画像 84 枚なら 65,856 要素です。既定の学習では自動微分の記録上限を超えると `Err` になります。指定上限が 65,536 を超えるときは行列積で直接勾配を求めます。切片を含めた重み数の上限は 65,536 です。画像の空間的な特徴も使うには [畳み込みモデル](../neural/) を試してください。

## 解法を選んで交差検証する

`fit_linear_qr(rows, y)` は標準化した特徴量に切片の列を足し、Householder QR 分解で最小二乗問題を解きます。学習率の調整が不要です。列が一次従属の場合や、切片を含む計画行列が 65,536 要素を超える場合は `Err` です。

`fit_linear_tol` と `fit_softmax_tol` は、既存の勾配降下版の末尾に許容誤差を追加した関数です。正の値を渡すと、各勾配の絶対値がすべてその値以下になった時点で学習を終えます。0 なら指定回数まで実行します。

- `cross_validate_linear(rows, y, k, seed)` は折りごとに訓練行だけを使って標準化と QR 分解を行います。結果の `predictions` は元の行順で、`mae` と `rmse` は全検証行で計算します。
- `cross_validate_softmax(rows, labels, classes, k, seed, rate, steps)` はクラスごとに検証行を均等に振り分け、行順の `predictions` と正解率 `accuracy` を返します。各クラスに 2 行以上が必要です。

## 元の単位で回帰式を読む

訓練で特徴量を標準化すると、学習した重みは特徴量が標準偏差 1 個分だけ増えたときの変化を表します。元の単位での傾きは各重みをその列の標準偏差で割って求めます。切片からは、変換後の各傾きに訓練時の列平均を掛けた値の合計を引きます。

```shiki
import std.ml as ml
fn main() -> Result[Unit, String] effects { Console } {
  let rows = [[2.0, 5.0], [2.0, 9.0], [4.0, 5.0], [4.0, 9.0]]
  let y = [1.0, 0.0, 6.0, 9.0]
  let model = ml.fit_linear_qr(rows, y)?
  let c = ml.original_coefficients(model)?
  println(c.weights[0].to_fixed(2).unwrap_or("?"))
  println(c.weights[1].to_fixed(2).unwrap_or("?"))
  println(c.intercept.to_fixed(2).unwrap_or("?"))
  let text = ml.encode_regressor(model)?
  let restored = ml.decode_regressor(text)?
  let mut predicted: Array[F64] = []
  for row in rows { predicted = predicted.push(ml.predict_linear(restored, row)?) }
  let score = ml.regression_scores(y, predicted)?
  println(score.r2.to_fixed(3).unwrap_or("?"))
  Ok(())
}
```

```text title="実行結果"
3.50
0.25
-8.25
0.926
```

この例の回帰式は `y = 3.50 x₁ + 0.25 x₂ − 8.25` です。訓練データを再び使って復元後の予測を確認しています。未知データでの精度は訓練から外した標本で評価してください。

| 取得する内容 | 回帰 | 多クラス分類のクラス k |
| --- | --- | --- |
| 訓練時の列別平均と標準偏差 | `regressor_scales(model)` | `classifier_scales(model)` |
| 標準化後の係数 | `coefficients(model)` | `class_coefficients(model, k)` |
| 元の尺度での係数 | `original_coefficients(model)` | `original_class_coefficients(model, k)` |

係数には列順の傾き `weights` と切片 `intercept` が含まれます。分類では各クラスの式の値が softmax に渡すスコアです。クラス番号は 0 から `model.classes − 1` までです。

## 指標と保存形式

`regression_scores(y, predicted)` は決定係数 `r2`、平均絶対誤差 `mae`、二乗平均平方根誤差 `rmse` を返します。決定係数は `1 − 残差平方和 / 全平方和` で、平均値を常に予測した場合より誤差が大きければ負になります。正解が一定の場合は決定係数が定義できず `Err` を返します。個別に使える `mae(y, predicted)` と `rmse(y, predicted)` はこの場合も計算できます。`r2(y, predicted)` で決定係数だけを求めることもできます。

保存には次の関数で作った JSON 文字列を使います。[ファイル操作](../files/)で書き込み、読み戻した文字列を対応する復元関数に渡します。

| モデル | 保存 | 復元 |
| --- | --- | --- |
| `Regressor` | `encode_regressor` | `decode_regressor` |
| `Classifier` | `encode_classifier` | `decode_classifier` |
| 1 変数の `Model` | `encode_model` | `decode_model` |

形式バージョン 1 はモデルの種類、クラス数、訓練時の平均と標準偏差、切片を含む重みを保存します。復元時にバージョンと種類、列数と重みの数、正の標準偏差、数値の有限性を検査します。列名や単位は含まれないので、特徴量の順序と単位は訓練時にそろえます。1 変数の `Model` では線形回帰なら `predict`、二値分類なら `probability` を使います。
