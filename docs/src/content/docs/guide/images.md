---
title: 画像をテンソルに変換する
description: PNG、JPEG、WebP、GIF のバイト列、画素、座標を区別しながら画像を加工し、学習用に正規化します。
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
| CLI インタプリタ・native | 65,536 | 16 MiB |
| Playground・Wasm | 4,096 | 1 MiB |

各辺は 1〜4096 です。Playground ではメモリ上の画像で試せます。メモリ上の画像処理は [単体の native・Wasm](../build/) にも対応します。ファイルを読み書きする非同期の例には CLI のインタプリタを使います。

## PNG の画素値をそのまま読み書きする

`decode` と `decode_bytes` は従来どおり PNG と JPEG を白背景の `Rgb8` に変換します。
階調やアルファを保持するには、PNG の整数配列を `decode_exact` に、`Bytes` を
`decode_exact_bytes` に渡します。対応する形式は次のとおりです。

| PNG の色タイプ | ビット深度 | `PixelFormat` | `Image.data` の画素順序 |
| --- | --- | --- | --- |
| 0（グレースケール） | 8 | `Gray8` | 濃度 |
| 0（グレースケール） | 16 | `Gray16` | 下位バイト、上位バイト |
| 2（RGB） | 8 | `Rgb8` | R、G、B |
| 6（RGBA） | 8 | `Rgba8` | R、G、B、A（アルファ乗算前） |

`png`、`png_bytes`、`to_png` はこの表の形式を書き出します。`Rgb8` では従来のエンコーダーを使います。
`png_exact` は全形式で同じ処理を使い、JS でも利用できます。`Gray16` は PNG 内では上位バイトが先です。
入出力は各辺 4096 以下、合計 65536 画素以下です。精度を保てない形式（パレット、`tRNS`、`F32` など）は
`Err` になります。画素以外のメタデータは保存されません。

```shiki
import std.image as img
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let data = bytes.from_array([0, 128, 1, 128])?
  let src = img.from_bytes(2, 1, img.Gray16, data)?
  let restored = img.decode_exact(img.png_exact(src)?)?
  assert restored.format == img.Gray16
  println(restored.data.to_array())
  Ok(())
}
```

```text title="実行結果"
[0, 128, 1, 128]
```

## WebP、GIF、AVIF を形式を指定して扱う

`detect_format`（`Bytes`）と `detect_format_bytes`（`Array[Int]`）は、先頭のバイト列から PNG、JPEG、WebP、GIF、AVIF を判別します。
`inspect` は画素を復号せずに、寸法、ビット深度、アルファの有無、フレーム数を返します。

`decode_format(data, img.Webp, img.decode_options())?` で読み、`encode_format(image, img.Webp, img.encode_options())?` で書き出します。
内容が指定した形式と違う場合や、その形式で表せない画像は `Err` になります。別の形式で代用することはありません。
`Bytes` を扱う `decode_format_bytes` と `encode_format_bytes`、形式ごとの `decode_webp`・`encode_webp`・`decode_gif`・`encode_gif` もあります。

| 形式 | 復号 | 符号化 | 指定できるオプション |
| --- | --- | --- | --- |
| PNG | 可 | 可 | なし。上の「画素値をそのまま読み書きする」と同じ |
| JPEG | 可（JS は不可） | 可（JS は不可） | `quality: Some(75)` |
| WebP | 可逆・非可逆、アルファ付き | 可逆・非可逆、アルファ付き | `quality: Some(0..=100)` で非可逆。省略すると可逆 |
| GIF | GIF87a・GIF89a、透明色、インターレース | 静止画の GIF89a | `colors: Some(2..=256)` で減色、`alpha_threshold` で半透明を 2 値化 |
| AVIF | 不可。`probe_avif` で寸法などを確認 | 不可 | なし |

実行中のターゲットでの対応状況は `codec_support(img.Jpeg)` の `can_decode`・`can_encode` で、できない理由や制限は `reason` で確認できます。
256 色を超える画像を `colors` なしで GIF にすると `Err` です。半透明の画素も `alpha_threshold` なしでは `Err` です。

アニメーションは既定で `Err` です。先頭のフレームだけを使う場合は、`img.DecodeOptions { first_frame: true, ..img.decode_options() }` を渡します。
画面より小さい GIF のフレームは、周囲を背景色で塗ります。透明色を使うフレームでは透明になります。
WebP と GIF の上限は各辺 16384、16777216 画素、64 MiB です。`max_pixels` でさらに小さくできます。
設計の理由と AVIF の扱いは [ADR 0467](https://github.com/ks250206/shiki-lang/blob/main/specification/0467-image-format-codecs.md) にあります。

## 画像をタイルに分けて処理する

`crop`、`flip_horizontal`、`flip_vertical`、時計回りの `rotate90` とタイル処理は
上の 4 形式と `F32` の画素をバイト単位で扱います。90 度回転では縦横の DPI も入れ替わります。
`Rgb8` の画像では、これらの処理と PNG 出力は編集後の `pixels` を読みます。
ほかの形式では `data` を読みます。変換結果では両方の内容が一致します。

`tiles(width, height, tile_w, tile_h, radius)` は画像を読み込まずにグリッドを作ります。
`grid.window(i)` は左上から行優先で数えた 0 始まりのタイルです。
出力領域は `[out_x, out_x + out_w) × [out_y, out_y + out_h)`、
入力領域はその周囲を半径分広げて画像内に収めた `in_x, in_y, in_w, in_h` です。
`out_offset_x, out_offset_y` はこの入力領域内での出力の左上を示します。
画像外にはみ出す幅は `oob_left, oob_right, oob_top, oob_bottom` です。

`extract_tile(src, window, mode)` は隣のタイルからも画素を読み、画像外だけを補います。
`Replicate` は端の画素を繰り返し、`Reflect` は端の画素を重複させずに折り返します。
幅または高さが 1 の方向では同じ画素を繰り返します。`Constant([0, 128])` のように
元の形式の 1 画素を指定すると、その値で埋めます。

`map_tiles` は各タイルを余白込みでフィルターに渡します。横一列分の処理結果を保持し、
各タイルの中心部分だけを画像の左上から 1 行ずつ出力に追加します。
たとえば `img.map_tiles(src, img.tiles(src.width, src.height, 4, 3, 1)?, img.Constant([0, 0, 0]), fn(t: img.Image) { t.convolve(kernel) })?`
で RGB 画像に 3×3 のカーネルを適用できます。フィルターは入力と同じ寸法・形式を返します。
出力を逐次保存する場合は、`window.writeback_row(filtered, y)?` で
出力画像の先頭からのバイト位置と、余白を除いた 1 行分の `Bytes` を取得できます（`0 <= y < out_h`）。
