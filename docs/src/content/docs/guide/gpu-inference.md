---
title: GPU でのローカル推論と 8 ビット量子化
description: 4 語のモデルを CPU と GPU で動かし、重みのサイズと予測スコアの違いを調べます。
---

[ローカル推論の例](../data-science/)と同じ 4 語のモデルで、入力「式」の続きを 2 トークン生成します。ここでは重みを直接記述するので、ファイルの読込権限やネットワーク接続は不要です。

## 元の重みと量子化した重みを比べる

`ai.quantize` は埋め込み行列と出力行列を別々に変換し、符号付きの 8 ビット整数を 4 個ずつまとめて保持します。元のモデルも引き続き使えます。

```shiki title="examples/gpu_inference.shiki"
import std.ai as ai
import std.numpy as np

fn compare() -> Result[Unit, String] effects { Console } {
  let tokens = ai.tokenizer(["式", "言語", "。", "！"])?
  let embedding = np.array([1.0, 0.0, 0.0, 1.0, 0.0, -1.0, -1.0, 0.0], [4, 2])?
  let output = np.array([-1.0, 2.0, 0.0, 0.0, 0.0, -1.0, 2.0, 0.0], [2, 4])?
  let model = ai.model(tokens, embedding, output)?
  let small = ai.quantize(model)?
  println(ai.packed_bytes(small))
  println("式" + ai.generate(model, "式", 2)?)
  println("式" + ai.generate_quantized(small, "式", 2)?)
  Ok(())
}

fn main() effects { Console } {
  match compare() {
    Ok(_) => (),
    Err(message) => println(message),
  }
}
```

```text title="実行結果"
16
式言語。
式言語。
```

1 行目は GPU に渡す重みのバイト数です。2 行列で合計 16 個の重みがあり、F32 で転送すると 64 バイト、量子化すると 16 バイトになります。`packed_bytes` は各行列を 4 バイト境界にそろえる余白を含みます。倍率や語彙、インタプリタ上の配列のメモリ使用量は含みません。

## 同じファイルを CPU と GPU で実行する

リポジトリのルートで次のコマンドを実行します。2 番目のコマンドには WebGPU 対応のアダプターが必要です。

```sh
cargo run --locked -- run examples/gpu_inference.shiki
cargo run --locked --features gpu -- run examples/gpu_inference.shiki --target gpu
```

CPU は F64 で計算します。`--target gpu` を指定すると、GPU が最後のトークンの注意スコア、ソフトマックス、出力行列との積を F32 で計算します。量子化した重みは GPU 上で読み出すときに倍率を掛けます。トークンの分割と最大値の選択は CPU が担当します。

## スコアの差を調べる

`ai.logits(model, ids)` と `ai.quantized_logits(small, ids)` は、語彙の順に次のトークンのスコアを返します。`ai.infer` と `ai.infer_quantized` は最大スコアの ID を返し、同点なら小さい ID を選びます。

たとえば出力行列の絶対値の最大は 2 なので、量子化の倍率は 2 / 127 です。重み −1 は整数 −64 に丸められ、計算時には約 −1.00787 になります。この例では生成結果が同じでも、候補のスコアが近いときは丸めによって選ばれる ID が変わることがあります。

入力は 1〜128 トークンです。範囲外の ID や不正な重み、GPU の F32 で安全に計算できない大きさの値には `Err` が返ります。GPU を指定した実行で失敗した場合、自動的に CPU で再試行することはありません。

## 射影済みの多頭注意を比較する

[多頭モデル](../data-science/) の `ai.multi_head(q, k, v, heads, causal)?` は形状が等しい 3 個の行列を受け取り、各行の結果をヘッド順に連結します。`causal` が真なら未来の位置を除外します。`--target gpu` ではこの注意計算を F32 の WGSL カーネルに渡します。位置の加算、Q・K・V への射影、語彙への射影と抽選はホストで行います。INT8 量子化は単一ヘッドのモデルで使えます。
