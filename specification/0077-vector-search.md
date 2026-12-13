# 0077 — std.vector：ベクトル検索と RAG の部品

採用。`Ai.embed`、`Ai.rerank`、`Ai.generate` に加えて、検索拡張生成（RAG）に必要な部品を移植可能な純 Shiki のモジュール `std.vector` と、ホスト操作 `Ai.embed_batch` で提供する。`std.vector` はホスト操作も Cargo の追加機能も使わない（`runtime_features()` は空）。インタプリタ・ネイティブ・Wasm で同じ結果になる。新しいクレートは追加しない。

## API（ADR 0067 に準拠）

- ベクトル演算はモジュール関数：`dot`、`l2_squared`、`l2`、`norm`、`normalize`、`cosine`。どれも 1〜8192 次元で長さが等しい有限値の配列を要求し、不正な入力と結果のオーバーフローを `Err` にする。`norm`・`l2`・`cosine` は最大絶対値で割ってから二乗し、途中のオーバーフローを避ける。零ベクトルの `cosine` は 0.0、`normalize` は `Err`。
- 索引の構築はモジュール関数、値に固有の操作は `impl` のメソッドにする。`vector.index(dim, metric)` が厳密な `Index`、`vector.hnsw(dim, metric, config)` が近似の `HnswIndex` を作る。両者は `add`・`add_batch`・`remove`・`len`・`is_empty`・`contains`・`ids`・`get`・`search`・`to_json` を共有し、`search(query, k)` は `Result[Array[SearchHit], String]` を返す。`SearchHit { id, score }` の `score` は常に大きいほど近い。`Metric` は `Cosine`（単位ベクトルに正規化して保持）、`Dot`、`L2`（ユークリッド距離の符号を反転）。同点は id の昇順に並べるので、結果は追加順に依存しない。
- 値は永続的で、`add` と `remove` は新しい索引を返し元の値を変えない。そのため保持する行をコピーする。大量の登録は `add_batch` を使う。`add_batch` は全件を検査してから追加し、1 件でも不正なら索引は変わらない。
- 予算：1 索引あたり 65536 件、次元 × 件数 4,194,304 値、`k` は 1〜4096、id は 1〜256 文字、本文は 1,048,576 文字、分割結果は 65536 個、BM25 の転置リストは 4,194,304 件まで。超える場合は `Err`。
- `HnswIndex` は Malkov と Yashunin の HNSW。新しいノードの近傍は論文の発見的選択（取り除いた候補で補充）、あふれた近傍リストは近い順に `m`（第 0 層は `2m`）件に切り詰める。`HnswConfig { m, ef_construction, ef_search, seed }` の既定は `hnsw_config(seed)` で 16・64・64。層は Park–Miller の乱数列で決め、`ln` を使わず `m^-l` との比較で求めるため、全実行環境でビット単位で同じグラフになる。`remove` は墓石を残して経路として使い続け、`compact()` が生存ノードから同じ設定で作り直す。探索で `k` 件に満たない場合は `ef` を倍にして再探索し、最後は厳密探索に切り替える。`search_ef(query, k, ef)` で精度と速度を調整できる。

## 分割、BM25、順位融合

- `Chunk { text, start, end }` は元の本文の文字位置（終端を含まない）を持つ。`chunk_chars(text, size, overlap)` は文字数、`chunk_words` は空白区切りの語数で窓を作る。`chunk_separator(text, separator, size, overlap)` と `chunk_sentences(text, size, overlap)` は区切り片または文を `size` 文字以内に詰め、`overlap` 個を次の塊の先頭に繰り返す。長すぎる片は文字で分け、新しい片を含まない塊は作らない。`texts(chunks)` が本文の配列を返す。
- 文の終わりは `。！？!?．` と改行、空白・閉じ括弧・末尾の前の `.` とする。`3.14` や `example.com` は分けない。閉じ括弧と引用符は直前の文に含め、`「」`・`『』`・`（）` などの内側の終端記号では分けない。改行は括弧の深さに関係なく文を終える。
- `tokenize(text, analyzer)` は小文字化し、`Whitespace` は空白で分けて両端の記号を除く。`Bigram` と `Unigram` は英数字の並びを語とし、かな・漢字・ハングルの並びを、前者は各文字と隣接 2 文字の組に、後者は各文字に分ける。`Bigram` が 1 文字を含むのは 1 文字の検索語にも一致させるため。
- `Bm25Index` は Okapi BM25。`bm25_options()` は `k1 = 1.5`、`b = 0.75`、`Bigram`。idf は `ln(1 + (N - df + 0.5) / (df + 0.5))` で常に正。検索語と 1 語以上共有する文書だけを返す。`remove` は転置リストからも除く。
- `rrf(rankings, constant, limit)` は Reciprocal Rank Fusion。各順位表で最初に現れた id に `1 / (constant + rank)`（rank は 1 起点）を加える。元のスコアの尺度を使わないため、類似度と BM25 をそのまま組み合わせられる。`hybrid_search(vector_hits, keyword_hits, limit)` は定数 60 の 2 系列版。

## 保存形式

`to_json()` と `vector.from_json(text)`・`vector.hnsw_from_json(text)` は、`format: "shiki-vector"`、`version: 1`、`kind`（`flat` または `hnsw`）を持つ JSON を使う。浮動小数点数は往復で値が変わらない。型付きの JSON 復号が未知のフィールド、型の違い、非有限値を拒否し、入出力を 4 MiB に制限する。続いて名前と版、計量の名前、次元、件数と値の数の一致、id の重複、単位ベクトル（`Cosine`）、HNSW の層（0〜16）、リンク表の長さ、各リンク先の範囲と層、近傍数の上限、入口と最上層、乱数の状態を検査する。墓石のノードは生存ノードと同じ id を持てる。読み込んだ HNSW は同じ乱数列から追加を続ける。BM25 は本文から作り直す。

## Ai.embed_batch

`Ai.embed_batch(inputs: Array[String])` は `await` 後に `Result[Array[Array[F64]], String]` を返す。`Ai.embed` と同じ `ai_embed` の許可、`Async`・`Network`・`LLM` を要求する。入力は 1〜256 件の空でない文字列で、`/v1/embeddings` に `input` の配列として 1 回で送る。本文 64 KiB の上限は要求全体にかかり、接続前に検査する。応答は入力と同数の行で、各 `index` が 1 回ずつ現れ、すべて同じ 1〜8192 次元の有限値であることを検査する。サーバーが並べ替えて返しても入力順の行を返す。応答の大きさは `receive_limit` で制限する。

[ガイド](../docs/src/content/docs/guide/rag.md)、[試験](../crates/shiki-interpreter/tests/vector_rag.rs)、[3 環境の一致](../crates/shiki-cli/tests/portable_standard.rs) を参照。
