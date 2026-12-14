---
title: 全結合層と畳み込み層で学習する
description: XOR と画像分類で学習と検証を試し、JSON や Safetensors に保存した重みで予測を再現します。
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
echo '{"files":{"root":"weights","allow":["read","create"]}}' > weights-policy.json
./shiki run examples/neural/checkpoint.shiki --policy weights-policy.json -- xor.json
```

再読込したモデルで同じ入力の予測が一致することを `assert` で検査し、約 −0.995、0.996、0.996、−0.997 が表示されます。既存のファイルには上書きできません。再実行する場合は新しい名前を指定します。

## Adam の係数と重み減衰を選ぶ

`nn.adam_with(p, 0.9, 0.999, 1.0e-8)?` は `nn.adam(p)` と同じ初期状態です。勾配とその二乗の移動平均に掛ける係数は各々 0 以上 1 未満、安定化定数は正にします。

`nn.adamw(p, 0.9, 0.999, 1.0e-8, 0.01)?` は勾配の移動平均に減衰分を混ぜず、各重みに `1 − 学習率 × 0.01` を掛けてから更新量を引きます。引数の末尾が減衰率です。学習率は `nn.step` ごとに変えられます。

## 連続値を回帰する

`nn.train_regression` は平均二乗誤差でネットワークを学習します。正解は `nn.regression_dataset(batch, targets)` に [件数、出力数] の行優先で渡します。出力数はモデルの最後の層の幅と同じにし、最後の層には `Softmax` を置かずに値をそのまま出力します。分類用の `nn.dataset` と `nn.train` は変わりません。

```shiki
import std.nn as nn

// y = x^2 sampled on [-1, 1]; every fourth point is held out.
fn curve(start: Int) -> Result[nn.RegressionDataset, String] {
  let mut xs: Array[F64] = []
  let mut ys: Array[F64] = []
  for i in 0..<40 {
    if (i % 4 == 3) == (start == 1) {
      let x = -1.0 + 2.0 * i.to_f64() / 39.0
      xs = xs.push(x)
      ys = ys.push(x * x)
    }
  }
  nn.regression_dataset(nn.batch([xs.len(), 1], xs)?, ys)
}

fn main() -> Result[Unit, String] effects { Console } {
  let train = curve(0)?
  let valid = curve(1)?
  let model = nn.sequential([1], [nn.Linear(16), nn.Relu, nn.Linear(1)], 42)?
  let result = nn.train_regression(model, train, valid, 8, 200, 7, 0.05)?
  println(result.loss[0] > result.loss[199])
  println(result.validation_mse[199] < 0.01)
  let y = nn.predict(result.model, nn.batch([1, 1], [0.5])?)?
  println(y[0].to_fixed(1).unwrap_or("?"))
  Ok(())
}
```

```text title="実行結果"
true
true
0.3
```

- シャッフル、ミニバッチ、確率的勾配降下法、シードの範囲（1〜2147483646）、上限は `nn.train` と同じです。各エポックの訓練中の平均損失を `loss`、更新後の検証用データの平均二乗誤差を `validation_mse` に返します。`model.train_regression_with(train, valid, options)` は `TrainOptions` を受け取ります。
- 損失は `nn.mse` と同じく全出力値の二乗誤差の平均です。二乗や合計が F64 の範囲を超える場合は、先に要素数で割ってから加算します。平均も非有限なら `Err` です。勾配は `nn.backward_mse(model, x, targets)?` で求めます。`nn.select_regression` または `data.select(indices)` で入力と正解を同じ順に取り出せます。`nn.predict(model, x)?` は [件数、出力数] の予測値を返します。
- 画像のまま出力するモデルは `Err` です。`Flatten` と `Linear` で特徴量ベクトルにしてください。
- `Linear`、`Conv2d`、プーリング、`Relu`、`BatchNorm2d` だけのモデルは、インタプリタ、ネイティブ、Wasm で同じ重みに学習します。`Tanh` と `Sigmoid` は各環境の数学ライブラリを使うため、分類の学習と同様に最下位の桁が異なることがあります。

## 畳み込みで線の向きを見分ける

`shiki run examples/cnn.shiki` で、ノイズを加えた 8 × 8 の画像を縦線と横線に分類します。訓練には 40 枚を使い、別の 20 枚で正解率が 95% 以上になることを確かめます。線の位置と画素の明るさを変えて、訓練と検証で同じ画像を使わないようにしています。

```shiki
import std.nn as nn
import std.safetensors as st

// Vertical vs horizontal strokes at varying positions, plus deterministic noise.
fn digits(n: Int, first: Int) -> Result[nn.Dataset, String] {
  let pixels = (0..<(n * 64)).map(fn(i: Int) {
      let sample = first + i / 64
      let pos = 1 + (sample / 2) % 5
      let axis = if sample % 2 == 0 { i % 8 } else { (i / 8) % 8 }
      let noise = ((sample * 43 + (i % 64) * (17 + sample)) % 29).to_f64() / 300.0
      if axis == pos || axis == pos + 1 { 1.0 - noise } else { noise }
    }).collect()
  let y = (0..<n).map(fn(i: Int) { (first + i) % 2 }).collect()
  nn.dataset(nn.batch([n, 1, 8, 8], pixels)?, y)
}

fn main() -> Result[Unit, String] effects { Console } {
  let train = digits(40, 0)?
  let test = digits(20, 40)?
  let layers = [nn.Conv2d(4, 3, 1, 0), nn.BatchNorm2d, nn.Relu,
    nn.MaxPool2d(2, 2), nn.Flatten, nn.Linear(2)]
  let model = nn.sequential([1, 8, 8], layers, 42)?
  let result = nn.train(model, train, test, 8, 6, 123, 0.08)?
  let saved = st.save_cnn(result.model)?
  let restored = st.load_cnn(saved, 65536)?
  let logits = nn.forward(restored, test.inputs)?
  assert logits == nn.forward(result.model, test.inputs)?
  let score = result.validation_accuracy[5]
  assert score >= 0.95
  println(score)
  Ok(())
}
```

```text title="実行結果"
1
```

`nn.batch` は画像を [枚数、チャンネル数、高さ、幅] の順に並べた NCHW 形式で受け取ります。`nn.sequential` の先頭引数は 1 枚の形です。[PNG や JPEG の変換](../images/)には `image.nchw` が使えます。ベクトル入力にも対応し、その場合のバッチは [件数、特徴量数] です。

| 層 | 処理 | 例の出力形状（1 枚） |
| --- | --- | --- |
| `Conv2d(4, 3, 1, 0)` | 4 個の 3 × 3 フィルターを 1 画素ずつ移動。外側のゼロ埋め幅は 0 | [4, 6, 6] |
| `BatchNorm2d` | チャンネルごとに正規化し、倍率と切片を学習 | [4, 6, 6] |
| `Relu` | 負の値を 0 にする | [4, 6, 6] |
| `MaxPool2d(2, 2)` | 2 × 2 ごとの最大値を、縦横 2 画素おきに取る | [4, 3, 3] |
| `Flatten` | 1 枚ごとに平らに並べる | [36] |
| `Linear(2)` | クラスごとのスコアを出す | [2] |

ほかに `AvgPool2d(窓幅, 歩幅)`、`Tanh`、`Sigmoid`、`Softmax` があります。層単体で計算する関数は `nn.conv2d(x, weights, bias, kernel, stride, padding)`、`nn.max_pool2d(x, window, stride)`、`nn.avg_pool2d`、`nn.flatten`、`nn.relu`、`nn.tanh`、`nn.sigmoid`、`nn.softmax` です。畳み込みの重みは出力チャンネル、入力チャンネル、縦、横の順（OIHW）で、フィルターは反転させず相互相関を計算します。

### 学習と検証の順序

1. `nn.dataset` にバッチと 0 始まりの正解ラベルを渡します。`nn.select(data, indices)` で画像とラベルを同じ順に取り出せます。訓練用と検証用は画像を拡張する前に分けます。
2. `nn.train(model, train, test, 8, 6, 123, 0.08)` はシード 123 で各エポックの訓練順をシャッフルし、8 枚ずつ学習率 0.08 の確率的勾配降下法で更新します。最後の端数も使います。これを 6 エポック繰り返し、各回の訓練中の平均損失を `loss`、更新後の検証正解率を `validation_accuracy` に返します。モデルの初期化とシャッフルのシードは別々で、ともに 1〜2147483646 です。
3. `BatchNorm2d` の平均と母分散は訓練中だけミニバッチから計算し、保存値を旧値の 0.9 倍と今回の値の 0.1 倍の和に更新します。検証と `nn.forward` には保存値を使います。分母の平方根を取る前に分散へ 0.00001 を足します。

学習の最後の層は 2 クラス以上のスコア（ロジット）を返すようにします。`nn.cross_entropy(logits, labels)` が log-softmax と交差エントロピーをまとめて計算するため、学習モデルの末尾に `Softmax` を置くと `Err` になります。推論で確率が必要なら `nn.softmax(logits)?` を呼びます。

勾配は `nn.backward(model, x, labels)?` で明示的に求めます。訓練時の平均損失 `loss`、`model.weights` と同順の勾配 `weights`、各入力画素の勾配 `input` が得られます。ロジットに対する勾配だけなら `nn.cross_entropy_gradient(logits, labels)?` を使います。`nn.backward` を呼ぶだけでは元のモデルは変化しません。

### 上限と GPU の選択

`nn.batch` と `nn.sequential` の既定の上限は 65,536 要素です。例えば 28 × 28 の白黒画像を 100 枚使うなら、`nn.batch_with_limit([100, 1, 28, 28], pixels, 262144)` と `nn.sequential_with_limit([1, 28, 28], layers, 42, 262144)` で双方の上限を指定します。指定範囲は 1〜1,048,576 です。モデル側では訓練入力、検証入力、全重み、ミニバッチの各層出力をそれぞれ検査します。層数は 1〜32、エポック数は 1〜10,000 です。計算量や中間結果の総量にも上限があります。中間結果が大きいときはミニバッチを小さくします。

GPU 対応 CLI なら `shiki run examples/cnn.shiki --target gpu` を試せます。畳み込みの各領域を行列に並べ、順伝播と逆伝播の行列積を全結合層とともに GPU の F32 で計算します。画素の並べ替え、プーリング、正規化、損失計算と更新は CPU で行います。通常の CPU 実行は F64 なので、丸めにより結果に差が出ることがあります。

### 保存したモデルと外部モデルを読む

`std.safetensors` の `save_cnn` はバイト列を返します。`parameters` が F64 の一次元テンソルで、正規化の移動平均と分散も含みます。メタデータ `shiki.cnn` に版番号 1、入力形状、層の構成を保存します。`load_cnn(bytes, limit)` は形状、重みの個数、有限性を検査します。[ファイルへの保存と読込](../files/)には `Fs.write_bytes` と `Fs.read_bytes` を使います。ファイル上限はヘッダーを含めて CLI・native で 512 KiB、Wasm で 64 KiB です。要素数の引き上げとは独立しています。

`nn.load_onnx(bytes, limit)?` で読み込んだモデルは `nn.infer_onnx(model, batch)?` で推論できます。対応するのは ONNX IR 3〜10、標準ドメインの opset 13〜21 の単一入出力、直列の一部のモデルです。入出力は FLOAT の 2 次元か NCHW で、可変にできるのはバッチ次元だけです。重みはファイル内の FLOAT 定数です。

- `Conv` は正方形カーネル、縦横同じ歩幅、上下左右同じゼロ埋め、グループ数と膨張率は 1 です。`MaxPool` と `AveragePool` は正方形の窓でゼロ埋めなしです。
- `Relu`、`Sigmoid`、`Tanh`、`Flatten`（軸 1）、`Gemm`（A は転置なし、α と β は 1）、2 次元の `Softmax`（軸 1 または −1）に対応します。未対応の演算や属性、分岐、外部の重みは `Err` になります。PyTorch のチェックポイントを直接読む機能はありません。

実際の手書き数字でも検査できます。ソースツリーで NumPy、scikit-learn、safetensors がある Python 環境から `python3 scripts/cnn_digits.py ./shiki` を実行してください。scikit-learn 付属の 8 × 8 の手書き数字で、各クラス 25 枚を学習し、別の 10 枚ずつを検証します。正解率が 70% 以上であることと、Python で読み出した全重みが一致することを確かめます。
