# ADR 0340 — JS・WasmGC の WebGPU 実行とネイティブ GPU との WGSL 共有

## 決定

Issue #553（Epic #550）。[ADR 0338](0338-core-ir-tensor-autodiff-and-stage2-gpu.md)
の型検査済み Core IR を使い、Stage 2 の `run` と `build` で
`--target js --webgpu` と `--target wasm-gc --webgpu` を受け付ける。
選択は明示的で、通常の CPU 実行は GPU も共有メモリも要求しない。
ビルド元の GPU や Cargo の `gpu` 機能には依存しない。Stage 0 の凍結範囲、
ユーザー ABI、コンパイラホスト ABI、ワークスペースの版は変更しない。

## コンパイルと実行

- `lower.native_checked`（プレリュードが必要なら `native_user`）と Core 最適化を経由する。
  引数なしの `main` を入口とし、既存の CPU 向け生成物キャッシュと旧経路への
  引き渡しを使わない。`--pipeline legacy`、`--policy`、プログラム引数、
  ライブラリの型宣言生成との併用は対象外とする。
- JS の出力は ES モジュールで、JS / TS から `await main({ stdout, stderr })` を呼ぶ。
  WasmGC は `.wasm` と同名の `.wasm.mjs` を一組として配布し、後者の
  `await run(bytes, { stdout, stderr })` に前者のバイト列を渡す。
  出力コールバックは省略可能で、インポートだけでは実行しない。
- WasmGC モジュールが各関数の制御フローと SSA レジスター（可変の
  `externref` GC 配列）を持つ。`shiki:webgpu` の `apply` と `test` は
  命令番号に対応する生成済みの式を実行し、GC 配列への読み書きはモジュールの
  `get` と `set` を使う。式の文字列を実行時に評価しない。この経路では
  後始末付きブロックを拒否する。従来の WasmGC ホストの import は変更しない。
- ブラウザでは HTTPS または localhost から同一オリジンで配信する。
  モジュール Worker を許可し、ページに `Cross-Origin-Opener-Policy: same-origin`
  と `Cross-Origin-Embedder-Policy: require-corp` を設定する。
  CLI の `run` では一時生成物を WebGPU 対応の Node.js で実行する。
  Playground の WASI インタプリタは引き続き CPU で実行する。

## 非同期境界と診断

デバイスを所有する側が `globalThis.navigator?.gpu` からアダプターを取得し、
`features.has("shader-f64")` が真の場合だけ `requiredFeatures` に指定する。
アダプターがない、デバイスを要求できない、共有メモリを使えない、または
必要な精度がない場合は `SHK-B002` と CPU 実行方法を返す。
`F64` Tensor は `shader-f64` を必須とし、精度を落とさない。スカラーの
`F64` はホストで扱う。実行済みの副作用を繰り返さないよう、自動再実行はしない。
CPU で実行するには `--target interpreter` を選ぶか、対応範囲内で
`--webgpu` を外して再ビルドする。

デバイス側は非同期のまま保つ。専用 Worker でプログラムを実行し、演算ごとに
型付き配列を送信して、Worker だけが `SharedArrayBuffer` の完了通知を待つ。
同期的な Wasm import、微分対象のクロージャ、テープを一度だけ順に実行できる。
JSPI やプログラム全体の再生は不要になる。代わりに演算ごとの転送が必要で、
小さいテンソルでは CPU より遅くなり得る。失敗時も Worker を終了し、
デバイスを破棄する。

## カーネル境界

`shiki-interpreter/src/wgsl.rs` は静的 WGSL 断片と閉じた演算の集合から
各精度 20 種と注意・推論の計 42 種を生成する。ネイティブの `wgpu` と
両 WebGPU 出力は同じ文字列を使う。ゲストの文字列、ポインター、数値を
WGSL に補間しない。行幅、行列の内側次元と列数はパイプライン定数
`width`、`k`、`n` で渡す。デバイスごとにモジュールを演算と精度で、
パイプラインをさらに定数値で区別してキャッシュする。

bind group 0 で入力を 0、必要な第 2 入力を 1、出力を 2 に置く。
要素演算、行列積、行集約、softmax とその逆伝播、注意、密行列と
INT8 の推論を実行する。量子化と形状・範囲の検査はホストで行い、
INT8 重みは符号付き 4 要素を 1 語に詰めたまま転送する。
計算結果は読み戻し用バッファへコピーし、`mapAsync(READ)` 後に
`getMappedRange()` の内容を複製してから `unmap()` する。
成功・失敗の両方で全バッファを破棄する。

## 検証

`webgpu_conformance` は同一の Shiki ソースを CPU、ネイティブ GPU、
JS と WasmGC で実行し、数値を許容誤差内で比較する。Node のテスト用
アダプターはバッファ、バインド、演算、キャッシュ、解放、読み戻し失敗を
検査する。非対応時の診断と `shader-f64` 要求も両出力で検査する。
`SHIKI_WEBGPU_PRELOAD` に WebGPU を提供する Node モジュールの絶対パスを
指定すると、実デバイスでも両出力の F32 計算を比較する。
`gpu_inference` は Naga で全カーネルを解析・検証し、使用するバインドを調べる。
両出力に含まれる文字列はカタログと完全一致することを検査する。
