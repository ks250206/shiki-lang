# ADR 0057 — GPU での単一ヘッド推論と INT8 量子化

[ADR 0044](0044-data-science.md) のローカルモデルに、最終行のロジットを取得する API、対称量子化、WebGPU での実行を加える。モデルの読込、トークンの最長一致、生成時の長さの制約は従来どおりとする。

## 値と API

`std.ai.model` は語彙数 N と幅 d に対して、埋め込み行列 E[N,d] と出力行列 P[d,N] を検査する。N は 1〜1,024、d は 1〜256、各行列は 65,536 要素以下とする。行優先で並べ、すべての重みが有限であることを要求する。

- `quantize(model)` は `Result[QuantizedModel, String]` を返す。語彙、幅、各行列の整数列と倍率だけを保持する。元の行列を保持しない。
- `packed_bytes(small)` は 2 行列を転送する際の整数列の合計バイト数を返す。倍率や実行時のオブジェクトのサイズは含まない。各行列は 4 × ⌈Nd / 4⌉ バイトである。
- `logits(model, ids)` と `quantized_logits(small, ids)` は `Result[Array[F64], String]` を返す。`ids` の長さは 1〜128、各値は 0 以上 N 未満である。
- `infer` と `infer_quantized` はロジット最大の ID を返す。同点なら小さい ID を選ぶ。`generate` と `generate_quantized` は続きの文字列だけを返す。どちらも各ステップの入力を最大 128 トークンに制限する。

## 数値と表現

行列ごとに最大絶対値を 127 で割った値を倍率 s とする。全要素が 0 なら s = 1 とする。各重み x に対して x/s を最も近い整数に丸め、中点はゼロから遠い方を選び、−127〜127 に制限する。積和では整数に倍率を掛けて使用する。

`Ai.quantize_i8` は 1〜65,536 個の F64 から `(Array[Int], F64)` を作る。各 `Int` に 4 個の符号付き 8 ビットの 2 の補数を下位バイトから格納し、最後のワードの未使用バイトを 0 とする。`Ai.logits(E, P, N, d, ids)` は F64 の配列を受ける。`Ai.logits_i8(E, P, N, d, ids, es, ps)` はワード列と 2 個の倍率を受ける。これらの組み込み関数も `Result` を返し、呼び出しごとに次元、長さ、ID と値を検査する。32 ビット符号なし整数に収まらないワード、−128、非ゼロのパディング、非正または非有限の倍率、倍率と 127 の積が非有限になる場合を拒否する。

## 計算とデバイス境界

最後の入力 ID の埋め込みを q とする。入力順に aᵢ = q·E[idᵢ] / √d を求める。最大値を引いたソフトマックスで正規化し、E[idᵢ] の加重和 h を求める。ロジットは hP である。インタプリタの CPU 処理、ネイティブ・Wasm 単体ビルドおよび JavaScript 出力は F64 で積和を計算する。自動微分の追跡値は受け付けない。

ネイティブの `gpu` 機能付きインタプリタで `--target gpu` を指定すると、検査済みの重みとパラメーターを 2 個の読み取り専用バッファに転送する。固定の [WGSL カーネル](../crates/shiki-interpreter/src/inference.wgsl) を 128 スレッドの 1 ワークグループで実行する。量子化時は整数列をそのまま転送し、シェーダーが各バイトを符号拡張する。スコアの計算、正規化、加重和と出力行列との積を F32 で計算し、N 個の結果のみを読み戻して F64 に拡張する。各トークンの生成ごとに転送と同期を行う。通常の `attention` API、トークンの分割と選択には CPU を使う。GPU セッションは呼び出し元のスレッドに限り有効で、別スレッドで実行するタスクには引き継がれない。

F32 への変換で非有限になる重み、正規化された正の F32 で表せない倍率、倍率と 127 の積が F32 で非有限になるケースを拒否する。E と P の絶対値の上界を e と p とし、d × e × max(e,p) が F32 最大有限値の 1/4 を超える場合は起動前に拒否する。量子化時の上界は各倍率の 127 倍とする。アダプターの選択やカーネル実行の失敗時に暗黙の CPU 切替は行わない。CPU と GPU でビット単位の一致や生成文字列の一致を一般には保証しない。

## 検証

[統合テスト](../crates/shiki-interpreter/tests/gpu_inference.rs)は [tiny.safetensors](../examples/inference/tiny.safetensors) を実際に読み込む。量子化による差を解析値と比べ、CPU と GPU のロジットを通常の重みと量子化した重みのそれぞれで比較する。幅 129、語彙数 131、入力 128 トークンの例でも最大絶対誤差が 10⁻⁵ 未満であることを検査する。これは当該テストの許容誤差である。WebGPU の検査にはソフトウェア Vulkan も利用できる。

```sh
cargo test --locked -p shiki-interpreter --test gpu_inference
cargo test --locked --features gpu --test gpu_inference --test science -- --include-ignored
```

[実行例](../examples/gpu_inference.shiki)と[手順](../docs/src/content/docs/guide/gpu-inference.md)を参照。
