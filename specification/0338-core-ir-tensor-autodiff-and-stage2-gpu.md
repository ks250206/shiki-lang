# ADR 0338 — Tensor・自動微分・推論の Core IR と Stage 2 の GPU 実行

## 決定

Issue #551（Epic #550）。`run`、`build`、`science` の `--target gpu` を
Core パイプラインに接続する。Stage 0 の凍結範囲、ユーザー ABI 3、
コンパイラホスト ABI 1、ワークスペースの版は維持する。

### 型と検証

- `Tensor[F32, 2, 3]` の dtype と全軸を Core の値の型に保持する。軸は
  特殊化後の正整数で、階数は 1〜8、要素数の積は 1,048,576 以下とする。
  `tensor.from_array` は実行時にも要素数を検査する。
- Stage 2 は `Tensor[F32, 2].zeros()`、`.ones()`、`.filled(k)`、
  `.from_array(xs)` と従来の `Tensor[F32, 2](xs)` を下降する。
  `reshape([1, 2])` は軸をリテラルに限り、要素数を保つ。
  `item()` は要素が一つのときだけ使える。Stage 0 で読める構文は
  固定されたパーサーと型検査器の範囲に限る。
- `tensor.*` は構築、形状・データの取得、転置、四則演算、スカラーの
  ブロードキャスト、符号反転、活性化、行列積、バイアス、集約、行別集約、
  softmax などを表す。行列積は内側の次元、両入力と出力の dtype、
  出力の両軸を検査する。行別集約の出力は行数と同じ長さのベクトルになる。
- `ad.grad`、`ad.value_and_grad`、`ad.hvp`、`ad.second_derivative` は
  純粋な一引数の関数を受け取る。引数と微分対象は同型で、戻り値は F64。
  HVP の方向も微分対象と同型とする。VM は追跡中の値を配列、レコード、
  キャプチャ間で保持し、検証済みの関数を同じ実行の環境で呼び出す。
  逆伝播とその方向微分は既存のテープ、行列積、層の微分則を共有する。
- `std.ai`、`std.nn`、`std.safetensors` の公開関数は通常の Core に
  下降する。ホスト境界は名前と引数数を固定した `Ai.*`、`Cnn.*`、
  `Safetensors.*`、`Random.*` およびチェックポイントの JSON 処理。
  Rust 側は標準関数の型表と Result・タプルの宣言を照合する。MHA、
  INT8 のパック済み重み、ONNX の読込、畳み込み、プーリングは既存の
  実装の制限を引き継ぐ。畳み込みでは入力パッチをタイルごとに展開し、
  順伝播と随伴の行列積をデバイスに渡す。
- 以上の命令には両コンパイラで保守的な効果分類を使う。戻り値が未使用でも、
  寸法の不一致、デバイスの失敗、テープやコールバックの実行を
  定数畳み込み、インライン化、不要値除去で消してはならない。

### SHKC-1 と実行経路

[ADR 0334](0334-binary-core-and-incremental-cache.md) の型タグ 0〜14 は
維持する。追加するタグ 15 は dtype の UTF-8 文字列と軸長の整数列を順に
格納する。Intrinsic は従来どおり名前で渡し、未知の名前は拒否する。
Core JSON では型を `{"Tensor":["F32",[2,3]]}` と表す。

Stage 2 のドライバがパッケージを読み、型検査し、main から到達する
関数を特殊化する。必要な場合は組み込み prelude をリンクする。
`\0gpu` サービスは SHKC-1 のユーザープログラム、操作、出力先、
診断形式とパイプライン指定を受け取る。ABI、プロファイル、ソース数を
照合し、Core を検証してから最適化し、実行可能性を確認する。
Stage 0 の明示選択時は Rust で下降し、同じ検証・実行処理に入る。

- `build --target gpu -o model.core` は検証済み Core のテキストを
  アトミックに保存する。省略時の拡張子は `.core`。デバイスの取得や
  ユーザープログラムの実行は行わない。
- `run --target gpu` は一つの wgpu セッションで Core VM を動かす。
  制御フロー、スカラー計算、ファイル形式の復号はホストが処理し、
  テンソルカーネルと推論には固定のシェーダーを用いる。
- `science --target gpu --seed 42` は `\0gpu-science` を通り、
  1,027 要素の F32 ベクトル二本から検証済み Core を構成する。
  加算・減算・乗算についてスカラー F32 との最大絶対誤差を比較する。
- `SHIKI_PIPELINE=core` と `--pipeline core` のいずれでも、失敗時に
  Stage 0 の再解析や旧評価器での再実行を行わない。`SHIKI_PIPELINE_TRACE`
  には `actualRoute` と `route` に `core` が入り、Stage 2 のサービスは
  `frontend` に `stage2` を記録する。

### 診断と試験

`gpu` 機能のないビルド、F16・BF16 テンソル、未対応の線形ソルバーは SHK-B001 で報告する。
F64 カーネルに必要な SHADER_F64 がない場合や、アダプター・デバイス取得、
ディスパッチに失敗した場合は SHK-B002 とする。
F64 を F32 に変換して実行することはない。

`gpu_core_stage2` は経路、実行結果、未使用の演算の診断、アダプターの
能力を制限した場合の動作を検査する。埋め込み版で実行すると Stage 2
サービスへの到達も検査する。デバイスが必要な試験には
`--features gpu` と `-- --include-ignored` を付ける。

CI の `selfhost-bootstrap` は `--keep-stage2 DIR` を使い、Stage 2 と 3 の
バイト一致および全段階の適合試験を確認してから、Stage 2 の `program.o`、
`compiler_host.c`、`runtime.c` を保存する。同じ OS・アーキテクチャの
`gpu` ジョブはこれらを `SHIKI_STAGE2_DIR` で取り込み、ソフトウェア Vulkan
で検査する。GPU 機能は埋め込み先の Rust ホストで有効にする。

## 追補: Wasm の CPU Tensor（Issue #645）

`compiler/wasmgc.shiki` は、`wasm-gc`、`wasm`（WASI Preview 1）、`wasip2` の
CPU 用 `tensor.*` をすべて Core から直接生成する。3 ターゲットは同じ生成器を
使い、実行ファイルにインタプリタを同梱しない。ループは単純なスカラーで、
SIMD と実行順の最適化は #652、自動微分は #646 で扱う。

### 値の表現と丸め

テンソルは行優先の `Array[F64]` で表す。形状は型にあり、実行時の値は持たない。
`F16`、`BF16`、`F32` の要素は、常にその精度で表せる値になっている。

- 要素ごとの演算は `F64` で計算し、結果を格納するときに一度だけ対象の精度へ
  丸める。スカラーの被演算子は先に丸めない（[ADR 0145](0145-tensor-scalar-operators.md)）。
- `sum`、`mean`、`max` は添字順の一本の `F64` の計算で、戻り値も `F64` とする。
  `F32` でも途中では丸めない。`row_*`、`softmax`、`matmul` は最後の格納時に
  一度だけ丸める（[ADR 0032](0032-precision.md)）。
- `sum` は `-0.0`、行列積の各要素は `+0.0` から始める。`max` は `-inf` から
  始めて NaN を読み飛ばし、等しい値では後の要素を残す。要素がすべて NaN の
  場合は `-inf` になる。`relu` は NaN を保ち、`-0.0` を `+0.0` にする。
- `F16` と `BF16` への丸めは、`Dtype::round` と同じく NaN の符号とペイロードを
  変えない。要素を移すだけの演算も変えない。算術演算が作る NaN と、Wasm の
  `f32.demote_f64` を使う `F32` への丸めでは、符号とペイロードをエンジンが選べる。
  そのため NaN のビット列は、ビット単位の一致の対象に含めない。
- `exp`、`log`、`tanh`、`softmax` は `fmath.rs`（[ADR 0135](0135-shared-transcendental-functions.md)）
  と同じ順序で計算し、ビット単位で一致させる。`map` の関数内で呼ぶスカラーの
  `F64.exp` なども、#643 から同じ実装を使うため一致する。
- `solve` と `least_squares` は `linear.rs` と同じ列ピボット付き
  ハウスホルダー QR 分解を行い、同じ `Err` を返す。特異な連立方程式は
  トラップせず、`Err("rank-deficient linear system")` を返す。解や入力が有限で
  ない場合は `Err("non-finite linear system or solution")` を返す。

### 対応表

| 分類 | Core の演算 | `F16` | `BF16` | `F32` | `F64` |
| --- | --- | --- | --- | --- | --- |
| 構築 | `from_array`、`zeros`、`ones`、`filled` | ○ | ○ | ○ | ○ |
| 参照と形状 | `data`、`shape`、`item`、`reshape`、`transpose`、`stop_gradient` | ○ | ○ | ○ | ○ |
| 四則 | `add`、`sub`、`mul`、`div`（テンソル同士、`F64` スカラー）、`neg` | ○ | ○ | ○ | ○ |
| 要素ごと | `relu`、`tanh`、`exp`、`log`、`sqrt`、`map` | ○ | ○ | ○ | ○ |
| 集約 | `sum`、`mean`、`max`、`row_sum`、`row_mean`、`row_max`、`softmax` | ○ | ○ | ○ | ○ |
| 線形代数 | `matmul`、`add_bias`、`solve`、`least_squares` | ○ | ○ | ○ | ○ |
| 行列分解 | `determinant`、`inverse`、`lu`、`cholesky`、`eigh`、`svd` | ○ | ○ | ○ | ○ |
| 融合 | `matmul_bias(_relu\|_tanh)`、`add_relu`、`add_tanh`、`mul_add(_relu)` | ○ | ○ | ○ | ○ |
| 比較と表示 | `==`、`!=`、`println`、レコードや配列の要素 | ○ | ○ | ○ | ○ |

○ は 3 ターゲットすべてで直接生成することを示す。`with_data` は `from_array` に
下降する。テンソルの最小値を求める演算は言語にない。融合した演算は GPU 用の
最適化だけが作るが、生成器は構成要素に分けて受け付ける。

Issue #1021 では [ADR 0023](0023-linear-systems.md) の行列分解を
`compiler/tensor_linear.shiki` の関数呼び出しに下降する。Native と JIT は
`solve` と `least_squares` も同じモジュールで計算し、Wasm はこの 2 メソッドに既存の
QR 分解を使う。`inverse` は全ターゲットで共通の関数が単位行列を右辺として解く。結果の形状と
タプルの順序は呼び出し側の型から決まり、実行時 ABI に変更はない。

| 対象 | 分類 | 診断と理由 |
| --- | --- | --- |
| `Int`、`Bool`、固定幅整数などの要素型 | 言語の仕様 | 構文解析で `SHK-P001`。テンソルの要素は浮動小数点 4 種に限る。検証を経ない Core が別の型を渡した場合、生成器は位置付きの `SHK-B001 tensor element type X` を返す |
| 要素数 0 の軸 | 言語の仕様 | 軸は正整数に限るため、空のテンソルは作れない。`Tensor[F64, 1]([])` は配列リテラルの長さが分かるため静的に `SHK-T009`。実行時に空と分かる配列は `SHK-R008` |
| 形状の異なる演算 | 言語の仕様 | 静的に `SHK-T009`。長さが実行時に決まる配列は `SHK-R008`。いずれもインタプリタと同じ |
| `to_csv`、`from_csv` | 未実装 | CSV の入出力は数値カーネルではない。`to_csv` は同じ `SHK-B001 unsupported Core method to_csv`。`from_csv` はメソッドでなく構築の式なので、未対応の式に共通の分岐を通り、位置付きの `SHK-B001 unsupported Core expression`（`wasm-gc` では `does not support expression`）になる |
| `grad`、`value_and_grad`、`hvp` | 未実装 | 位置付きの `SHK-B001 intrinsic ad.*`。#646 で扱う |
| GPU、SIMD | 範囲外 | `--webgpu` は ADR 0340、SIMD は #652 |

`--target wasm` は `--pipeline core` がない場合に限り、未実装の演算を使う
プログラムへ従来どおりインタプリタを同梱する。`SHIKI_PIPELINE_TRACE` には
`legacy_fallback` が残る。

WASI の `F64` の十進表示は、16 桁以上の値などで最後の桁が異なっていた。
テンソルが直接生成になると `--target wasm` の利用者にも差が見えるため、
正確な整数演算で最短表現を求める処理に置き換えた
（[ADR 0311](0311-direct-wasi-preview1-binary-emitter.md)）。
テンソルとスカラーの表示は全ターゲットで一致する。

### 診断の位置

ソースから生成器を実行するとき、`emit-wasi` は失敗を
`CODE FILE:START:END MESSAGE` の一行で標準エラーに出力する。
ホストは位置を元のファイルに対応付け、Stage 2 と同じく利用者のソースを示す。
生成器はファイルをスナップショットの順に数えるため、`wasm-gc` の `shiki.sites` が
持つ実行時の位置と呼び出し元も、同じ対応で書き換えてから出力する。ソースのない
ライブラリ内の位置はファイル番号を `null` にし、CLI は位置を持つ最も近い呼び出し元を
示す。生成コード用の番地を使うと、配列定数など無関係な位置に解決されうるためである。
位置を持つ呼び出し元が一つもなければ、ファイル名だけを示し、JSON の `startByte` と
`endByte` は 0 になる。パッケージ版の Stage 2 も同じ規則に従う。

### インタプリタ側の修正

比較の過程で、基準となる実装にも規定との差が見つかった。

- 既定の Core VM は、テンソルと演算する `F64` スカラーを先に対象の精度へ丸めて
  いた。ADR 0145 と他の実装に合わせ、結果だけを丸める。自動微分の記録中も同じで、
  `value_and_grad(f)` の値は `f` の値と一致する。スカラー自身が微分の対象でも
  変わらない。勾配と `hvp` は、繰り返し使うスカラーへの寄与を要素の昇順に足す。
  この演算と、その勾配・接線の計算は、GPU の実行中もホストの `F64` で行う。
  デバイスへ送ると、スカラーが演算の前に `F32` へ丸められるためである。
  微分の対象であるスカラーとテンソルの演算を受け付けるのは Core だけで、旧評価器と
  Native・JS は従来どおり `unsupported operation on a differentiated F64` を返す。
- Wasm の `F64.min` と `F64.max` は、`(-0.0).max(0.0)` でインタプリタと異なる
  符号のゼロを返していた。等しい場合は呼び出し側の値を返す。
- `wasm-gc` のホストは `SHK-R008` のトラップを不正な報告として扱っていた。

`selfhost_wasm_tensor` は、表の全演算と全要素型をインタプリタとビット単位で比較し、
経路の記録が `core` であることを確認する。NaN は NaN であることだけを比べ、丸めと移動で
ビット列が変わらないことは `nan_bits_survive_storage` で別に確かめる。
