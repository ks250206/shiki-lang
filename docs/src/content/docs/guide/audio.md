---
title: 音声ファイル（WAV）
description: std.audio で WAV を読み書きし、std.dsp のフィルタや Welch 法のスペクトル、std.plot の図につなげます。
---

`std.audio` は音声のサンプル列 `Audio` と WAV（RIFF/WAVE）の読み書きを扱います。関数はすべて純粋な Shiki で書かれ、インタプリタ・ネイティブ・WASM で同じ結果になります。ファイルの読み書きは呼び出し側が `std.fs` と `FileSystem` の許可で行います。

## Audio

`Audio { rate, channels, samples }` はサンプリング周波数（Hz）、チャネル数、チャネルを交互に並べた `F64` のサンプル列です。`samples[frame * channels + ch]` が各フレームの値で、整数形式の満尺が `[-1.0, 1.0]` に対応します。次の条件を `invariant` で保証します。

- `rate` は 1〜4,000,000 Hz、`channels` は 1〜16
- `samples.len()` はチャネル数の倍数で、`audio.max_samples()`（2²⁴）以下
- すべてのサンプルが有限（NaN と無限大を含まない）

作るときは `audio.new(rate, channels, samples)`、`audio.mono(rate, samples)`、チャネルごとの配列から交互に並べる `audio.from_channels(rate, [left, right])`、`audio.sine(rate, hz, secs, amplitude)`、`audio.silence(rate, channels, frames)` を使います。条件を満たさなければ `Err` を返します。

メソッドは `frame_count()`、`duration_secs()`、`channel(ch)`（モノラルの配列）、`to_channels()`、`to_mono()`（チャネルの平均）、`frames(start, end)`、`gain(factor)`、`peak()`、`rms()`、`to_wav(format)` です。`map_channels(f)` と `try_map_channels(f)` は各チャネルに関数を適用して組み直します。`dsp.filter_iir` や `dsp.filtfilt` のように長さを保つ関数を渡します。

## WAV の読み書き

`audio.decode_wav(bytes)` は次の形式を読みます。

| 形式 | 書式タグ | 値の変換 |
| --- | --- | --- |
| 8 ビット PCM（符号なし） | 1 | `(b - 128) / 128` |
| 16・24・32 ビット PCM（符号付き、リトルエンディアン） | 1 | `s / 2^(bits - 1)` |
| IEEE 754 32 ビット浮動小数点 | 3 | そのまま（範囲外の値も保持） |

`WAVE_FORMAT_EXTENSIBLE`（タグ 0xFFFE）は、サブフォーマットが PCM か IEEE float の標準 GUID なら読みます。整数 PCM で有効ビット数が容器より小さい場合（32 ビット容器の 24 ビットなど）は、左詰めの値として下位の詰め物ビットを 0 にして読みます。`LIST`・`JUNK`・`fact`・`cue ` などの未知のチャンクは飛ばし、奇数長のチャンクの詰め物にも対応します。データ末尾の不完全なフレームは無視します。

次の場合は `Err` を返し、トラップしません：RIFF/WAVE の署名がない、`fmt ` がない・重複する・`data` より後にある、チャンクの長さがファイルを超える、未対応の書式タグやビット深度、ブロック長の不一致、チャネル数やサンプリング周波数が範囲外、浮動小数点の NaN と無限大、0〜255 以外の値。サンプル数はヘッダーから先に確かめるので、壊れたヘッダーが大きな割り当てを起こすことはありません。上限を下げるには `audio.decode_wav_with_limit(bytes, limit)` を使います。`audio.inspect_wav(bytes)` はサンプルを読まずに形式、周波数、チャネル数、フレーム数を返します。

書き出しは `audio.encode_wav(a, format)`（または `a.to_wav(format)`）で、`format` は `audio.Pcm8`、`audio.Pcm16`、`audio.Pcm24`、`audio.Pcm32`、`audio.Float32` です。`audio.encode_wav_pcm16(a)` と `audio.encode_wav_f32(a)` は省略形です。サンプルは `[-1.0, 1.0]` に切り詰め、整数形式は `2^(bits - 1)` 倍して最も近い整数に丸めます（正の満尺は `2^(bits - 1) - 1`）。PCM は 16 バイトの `fmt ` チャンク、浮動小数点は書式タグ 3 と `fact` チャンクを持つ標準的なファイルになります。読み戻すと、整数形式では 1 段階の半分以内、`Float32` では単精度の丸め誤差以内で元の値に戻ります。

## std.dsp と std.plot につなぐ

```shiki
import std.audio
import std.dsp

fn main() -> Result[Unit, String] effects { Console } {
  // 440 Hz（左）と 3 kHz（右）のステレオを 16 ビット PCM の WAV にして読み戻します。
  let left = audio.sine(16000, 440.0, 0.25, 0.5)?
  let right = audio.sine(16000, 3000.0, 0.25, 0.5)?
  let stereo = audio.from_channels(16000, [left.samples, right.samples])?
  let file = stereo.to_wav(audio.Pcm16)?
  println(file.len().to_string() + " バイト")
  let a = audio.decode_wav(file)?
  println(a.channels.to_string() + " ch、" + a.frame_count().to_string() + " フレーム、" + a.duration_secs().to_string() + " 秒")

  // 各チャネルに 1 kHz の低域通過フィルタをかけ、Welch 法で PSD を求めます。
  let lowpass = dsp.butterworth_lowpass(1000.0, 16000.0)?
  let filtered = a.map_channels(fn(x: Array[F64]) { dsp.filtfilt(x, lowpass) })?
  let opts = dsp.default_welch_options(256)?
  for ch in 0..<2 {
    let psd = dsp.welch_psd(filtered.channel(ch)?, 16000.0, opts)?
    let mut best = 0
    for k in 0..<psd.power.len() { if psd.power[k] > psd.power[best] { best = k } }
    println("ch" + ch.to_string() + "：ピーク " + psd.frequencies[best].to_string() + " Hz、RMS " + audio.mono(16000, filtered.channel(ch)?)?.rms().to_fixed(3).unwrap_or("?"))
  }
  println(audio.decode_wav([82, 73, 70, 70, 4, 0, 0, 0, 87, 65, 86, 69]))
  Ok(())
}
```

```text title="実行結果"
16044 バイト
2 ch、4000 フレーム、0.25 秒
ch0：ピーク 437.5 Hz、RMS 0.341
ch1：ピーク 3000 Hz、RMS 0.010
Err("WAV: missing fmt chunk")
```

左の 440 Hz は 1 kHz の低域通過フィルタをほぼそのまま通り、右の 3 kHz は大きく減衰します。Welch 法の区間長 256 では周波数の刻みが 62.5 Hz なので、440 Hz のピークは 437.5 Hz の位置に出ます。

[examples/audio/main.shiki](https://github.com/ks250206/shiki-lang/blob/main/examples/audio/main.shiki) は WAV ファイル（指定がなければ合成音）を読み、フィルタ後の音を `filtered.wav` に書き、フィルタ前後のパワースペクトル密度を `plot.line` で重ねた `spectrum.svg` を書き出します。

```sh
shiki run examples/audio/main.shiki --policy examples/audio/access.json -- input.wav
```

`input.wav` は `examples/audio/work` からの相対パスです。`std.plot` の系列は 1024 点までなので、長い波形を描くときは `a.frames(start, end)` で切り出すか `dsp.resample_linear` で間引きます。
