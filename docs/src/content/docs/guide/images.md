---
title: 画像をテンソルに変換する
description: PNG と JPEG のバイト列、画素、座標を区別しながら画像を加工し、学習用に正規化します。
---

[Playground で実行](../../playground/?example=images)するか、`shiki run examples/images.shiki` を実行します。2 行 2 列の画像に、左上から赤、緑、青、白を置きます。1 画素は RGB の 3 個の整数で、それぞれ 0〜255 です。

```shiki
import std.image as img

fn process() -> Result[Array[F64], String] {
  let rgb = img.rgb(2, 2, [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255])?
  let png = img.png(rgb)?
  let restored = img.decode(png)?
  assert rgb == restored
  let photo = img.decode(img.jpeg(rgb)?)?
  assert photo.width == 2 && photo.height == 2
  let mono = img.gray(restored)?
  let top = img.crop(mono, 0, 0, 2, 1)?
  assert top.pixels == [54, 54, 54, 182, 182, 182]
  let box = img.resize(restored, 1, 1)?
  assert box.width == 1
  let kernel = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]
  let filtered = img.convolve(restored, kernel)?
  let data = img.normalized(filtered, 2, 2)?
  let tensor = Tensor[F32, 2, 2, 3](data)
  Ok(tensor.data())
}

fn main() effects { Console } {
  println(process())
}
```

```text title="実行結果"
Ok([1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 1])
```

PNG は全画素の一致、不可逆圧縮の JPEG は寸法を確認しています。画像は符号化された sRGB として扱い、透明な部分は白に合成します。ICC プロファイルの変換と EXIF の向き補正は行いません。

## 座標、色、形状

- `crop(image, x, y, width, height)` の原点は左上です。画像からはみ出すと `Err` です。新しいコードでは ADR 0067 に沿った名前付き構造体 `img.crop_rect(image.CropRect { x: 0, y: 0, width: 2, height: 1 })?` とメソッド形式（`img.resize(w, h)?`、`img.to_gray()?`、`img.to_png()?`、`img.to_jpeg()?`）を推奨します。`resize` は最近傍を選びます。
- `gray` は 0.2126 R + 0.7152 G + 0.0722 B を丸めて RGB に入れます。例では赤が 54、緑が 182 です。
- `convolve` は 3 行 3 列のカーネルを縦横に反転して適用し、画像の外側を 0 とします。結果は四捨五入して 0〜255 に制限します。例の中央だけが 1 のカーネルは元の色を保ちます。
- `normalized` は**高さ、幅**を検査してから、値を 255 で割ります。テンソルは高さ、幅、チャンネルの順です。[学習](../neural/) に渡す前の処理に使います。

## 1 チャンネルに変換して訓練用の画像を増やす

`gray1` は 1 画素 1 個の整数を持つ `GrayImage` を返します。`nchw` と `nhwc` に同じ大きさの RGB 画像を渡すと、各値を 255 で割ったバッチを作れます。第 2 引数が `true` なら 1 チャンネルの白黒、`false` なら 3 チャンネルの RGB です。末尾の引数はバッチ全体の要素数の上限で、1〜1,048,576 の範囲で指定します。

```shiki
import std.image as img

fn main() -> Result[Unit, String] effects { Console } {
  let source = img.rgb(2, 1, [255, 0, 0, 0, 255, 0])?
  println(img.gray1(source)?.pixels)
  let images = [source, img.flip_horizontal(source)?]
  let batch = img.nchw(images, true, 4)?
  println(batch.shape)
  assert batch.values[0] == 54.0 / 255.0
  let rgb = img.nhwc(images, false, 12)?
  println(rgb.shape)
  assert img.to_nhwc(img.to_nchw(rgb, 12)?)? == rgb
  Ok(())
}
```

```text title="実行結果"
[54, 182]
[2, 1, 1, 2]
[2, 1, 2, 3]
```

NCHW は枚数・チャンネル数・高さ・幅、NHWC は枚数・高さ・幅・チャンネル数の順です。`nchw` と `to_nchw` の結果はそのまま [畳み込みモデル](../neural/) に渡せる `nn.Batch` です。

`flip_horizontal` は左右、`flip_vertical` は上下に反転します。`rotate90` は時計回りに 90 度回転し、幅と高さが入れ替わります。`crop` で一部を切り抜いたら、必要に応じて `resize` で寸法をそろえます。画像を拡張するのは訓練用だけにし、数字の 6 と 9 のように変換で正解が変わる場合に注意します。

## ファイルを読む

CLI では入力を `photos` に置き、書き込み先を `thumbnails` に分けます。許可するルートは両方を含む現在のディレクトリです。

```sh
mkdir thumbnails
echo '{"files":{"root":".","allow":["read","create"]}}' > images-policy.json
./shiki run examples/thumbnail.shiki --policy images-policy.json -- photos/sample.jpg thumbnails/small.png
```

`Fs.read_bytes` と `Fs.write_bytes` は Async と FileSystem を要求します。保存するのは 32 × 32 のグレースケール PNG です。既存ファイルは上書きしません。

| 実行環境 | 画素数の上限 | バイト列の上限 |
| --- | ---: | ---: |
| CLI インタプリタ・native | 65,536 | 512 KiB |
| Playground・Wasm | 4,096 | 64 KiB |

各辺は 1〜4096 です。Playground ではメモリ上の画像で試せます。メモリ上の画像処理は [単体の native・Wasm](../build/) にも対応します。ファイルを読み書きする非同期の例には CLI のインタプリタを使います。
