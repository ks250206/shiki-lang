# 0075 — std.audio：音声サンプル列と WAV の読み書き

採用。音声ファイル（WAV）を読み書きし、`std.dsp`（フィルタ、Welch 法、STFT）と `std.plot` に渡せるようにする（#127）。新しい依存クレートは追加せず、純粋な Shiki で書く。インタプリタ・ネイティブ AOT・WASM AOT で同じ結果になる。

## API（ADR 0067 に準拠）

- 値の型：`Audio { pub rate: Int, pub channels: Int, pub samples: Array[F64] }`。サンプルはチャネルを交互に並べたフレーム順（`samples[frame * channels + ch]`）。不変条件は `invariant` で表す：`rate` は 1〜4,000,000 Hz、`channels` は 1〜16、`samples.len()` はチャネル数の倍数かつ `max_samples()`（2²⁴ = 16,777,216、`F64` で 128 MiB）以下、全サンプルが有限。値の範囲は不変条件に含めない。フィルタの行き過ぎや浮動小数点 WAV の範囲外の値を保持できるようにするためで、範囲は書き出し時に切り詰める。
- 構築はモジュール関数で `Result` を返す：`audio.new(rate, channels, samples)`、`audio.mono(rate, samples)`、`audio.from_channels(rate, channels)`、`audio.silence(rate, channels, frames)`、`audio.sine(rate, hz, secs, amplitude)`。どの理由で失敗したかを文字列で返すため、`try_from` の前に個別に検査する。
- 値に固有の操作は `impl Audio` のメソッド：`frame_count()`、`duration_secs()`、`channel(ch)?`、`to_channels()`、`to_mono()?`、`frames(start, end)?`、`gain(f)?`、`peak()`、`rms()`（ピークで割ってから二乗和をとるので、`1e200` のような大きな有限値でも溢れない）、`map_channels(f)?`、`try_map_channels(f)?`、`to_wav(format)?`。`map_channels` は `dsp.filter_iir(x, bq)` のような 1 チャネルの関数をそのまま渡すための入口で、長さが変わると `Err`。
- 外部表現からの復元・変換はモジュール関数：`audio.decode_wav(bytes) -> Result[Audio, String]`、`audio.decode_wav_with_limit(bytes, limit)`、`audio.inspect_wav(bytes) -> Result[WavInfo, String]`、`audio.encode_wav(audio, format) -> Result[Array[Int], String]` と省略形 `encode_wav_pcm16`・`encode_wav_f32`。形式は列挙型 `WavFormat { Pcm8, Pcm16, Pcm24, Pcm32, Float32 }`、`audio.bits_per_sample(format)`。名前は Issue の指定と `image.decode` の系列に合わせ、`from_wav` などの別名は作らない。

## WAV の解釈

- RIFF/WAVE のチャンクを順に読み、`fmt ` の後の最初の `data` で止まる。未知のチャンク（`LIST`、`JUNK`、`fact`、`cue ` など）は飛ばし、奇数長のチャンクは 1 バイトの詰め物を飛ばす。RIFF の長さがファイルより大きい（ストリーミング書き出しの仮の値など）場合は実際の長さを境界とし、小さい場合は RIFF の範囲だけを読む。
- 書式タグ 1（PCM 8/16/24/32 ビット）と 3（IEEE 754 binary32）、および `WAVE_FORMAT_EXTENSIBLE` でサブフォーマット GUID が標準の PCM か IEEE float のもの。`wValidBitsPerSample` が容器より小さい整数 PCM（例：32 ビット容器の 24 ビット）は、規格どおり値が容器の上位に左詰めされているとみなし、下位の `bits - valid` ビットの詰め物を 0 にしてから容器の幅で正規化する（詰め物にゴミを残す書き手があっても値は変わらない）。`wValidBitsPerSample = 0` は容器全体が有効とみなす。浮動小数点で有効ビットが 32 以外なら拒否する。ブロック長が `channels × bits / 8` と一致しなければ拒否する。ADPCM、μ-law、64 ビット浮動小数点、ビッグエンディアンの RIFX は対象外。
- 値の変換：8 ビットは `(b - 128) / 128`、符号付き整数は `s / 2^(bits - 1)`。浮動小数点は指数と仮数から 2 のべき乗との積で正確に復元し（非正規化数を含む）、NaN と無限大は `Err`。範囲外の有限値はそのまま保持する。
- 拒否するもの：署名の欠落、`fmt ` の欠落・重複・`data` より後、長さがファイルを超えるチャンク（`data` は「truncated」）、未対応のタグとビット深度、範囲外のチャネル数と周波数、0〜255 以外の値。データ末尾の不完全なフレームは無視する（多くの読み込み側と同じ）。
- 資源上限：サンプル数はヘッダーから `frames × channels` として先に計算し、`limit`（既定は `max_samples()`）を超えれば割り当て前に `Err`。チャンク長はファイル内に収まることを確かめてから使うため、巨大な長さの宣言で大きな割り当ては起きない。

## 書き出し

- PCM は 16 バイトの `fmt `（タグ 1）、`Float32` は 18 バイトの `fmt `（タグ 3、`cbSize = 0`）と `fact` チャンクを書く。データが奇数長なら詰め物を加える。3 チャネル以上や 24 ビット以上でも `WAVE_FORMAT_EXTENSIBLE` は使わない（主要な読み込み側はタグ 1 を受け付ける）。
- サンプルを `[-1.0, 1.0]` に切り詰め、整数形式は `round(x × 2^(bits - 1))` を `2^(bits - 1) - 1` で頭打ちにする。`decode_wav` との往復で、2^-(bits-1) の倍数は正確に戻る（+1.0 は最大の正の値になる）。NaN は `Audio` の不変条件で構築時に拒否されるため、書き出しは全域で定義される。`Float32` は `bytes.f32_to_le`（最近接偶数丸め）を使う。
- RIFF の長さが 32 ビットを超える場合は `Err`。

## 検証

`crates/shiki-interpreter/tests/audio.rs` は WAV を試験側でバイト単位に組み立て、期待値を独立に計算する：5 形式すべての復号（非正規化数と負のゼロを含む）、`LIST`・`JUNK`・奇数長チャンクの読み飛ばし、`WAVE_FORMAT_EXTENSIBLE`、不完全なフレームと RIFF 長の扱い、19 種の不正・途中切れ・巨大長の拒否、書き出したバイト列と参照実装の一致、モノラルと多チャネルの往復、`Audio` の不変条件とメソッド、`std.dsp` の低域通過フィルタと Welch 法、`std.plot` への接続。`crates/shiki-cli/tests/portable_standard.rs` の `portable_audio_wav_and_dsp_agree` はインタプリタ・ネイティブ・WASM の出力の一致を確かめる。

インタプリタでの性能：`out = out.push(x)` の形を保ち、連鎖した `push` や引数に `if` 式を書く形を避けると、配列はその場で伸び、44.1 kHz ステレオ 10 秒の書き出しと読み込みが線形時間で終わる。
