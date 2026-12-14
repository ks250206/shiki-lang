---
title: ベクトル検索と RAG
description: 文章を分割して埋め込み、ベクトルと BM25 の索引で検索します。順位を統合して再順位付けし、根拠を添えて生成を依頼します。
---

検索拡張生成（RAG）は、資料から質問に関係する部分を探し、その部分を根拠としてモデルに渡す方法です。`std.vector` は分割・索引・検索・順位の統合を純 Shiki で提供します。ホストへのアクセスを含まないため、インタプリタ・ネイティブ・Wasm で同じ結果になります。埋め込み・再順位付け・生成は [AI サービス](../ai-services/) の `Ai.embed_batch`、`Ai.rerank`、`Ai.generate` を使います。

## 分割してキーワードとベクトルで探す

`chunk_sentences` は `。！？` や改行などの文の終わりで分け、指定した文字数以内に文を詰めます。3 番目の引数は、次の塊の先頭に繰り返す文の数です。`start` と `end` は元の文章での文字位置なので、引用元の表示に使えます。

```shiki
import std.vector

fn show(hits: Array[vector.SearchHit]) -> String {
  hits.iter().map(fn(h: vector.SearchHit) { h.id + " " + h.score.to_fixed(3).unwrap_or("?") }).collect().join(", ")
}

fn main() -> Result[Unit, String] effects { Console } {
  let manual = "Shiki は効果を型で検査します。ネットワークには許可が必要です。\n埋め込みは Ai.embed_batch でまとめて計算します。検索結果は Ai.rerank で並べ替えます。"
  let chunks = vector.chunk_sentences(manual, 40, 1)?
  for c in chunks { println((c.start, c.end, c.text)) }

  let texts = vector.texts(chunks)
  let ids = ["c0", "c1", "c2"]
  let keywords = vector.bm25(vector.bm25_options())?.add_batch(ids, texts)?
  println(show(keywords.search("ネットワークの許可", 2)?))

  // 本番では Ai.embed_batch(texts) の結果を使う
  let rows = [[0.9, 0.1, 0.0], [0.2, 0.9, 0.1], [0.1, 0.3, 0.9]]
  let dense = vector.index(3, vector.Cosine)?.add_batch(ids, rows)?
  let hits = dense.search([0.1, 0.4, 0.8], 2)?
  println(show(hits))
  println(show(vector.hybrid_search(hits, keywords.search("埋め込み", 2)?, 2)?))
  Ok(())
}
```

```text title="実行結果"
(0, 34, "Shiki は効果を型で検査します。ネットワークには許可が必要です。")
(35, 67, "埋め込みは Ai.embed_batch でまとめて計算します。")
(67, 91, "検索結果は Ai.rerank で並べ替えます。")
c0 11.448
c2 0.990, c1 0.551
c1 0.033, c2 0.016
```

- `bm25_options()` は `k1 = 1.5`、`b = 0.75` の Okapi BM25 で、日本語は各文字と隣接 2 文字の組を検索語にします。分かち書きをしなくても「ネットワークの許可」で最初の塊が見つかります。英語だけの資料なら `vector.Bm25Options { k1: 1.2, b: 0.75, analyzer: vector.Whitespace }` のように空白区切りにできます。
- `Index` は全件と比べる厳密な検索です。`Cosine` は登録時に単位ベクトルに正規化します。`Dot` と `L2` も選べます。`score` は常に大きいほど近く、`L2` ではユークリッド距離に負号を付けた値です。
- `hybrid_search` は Reciprocal Rank Fusion で 2 つの順位を統合します。スコアの尺度は使わず、順位 r に `1 / (60 + r)` を加えます。BM25 で 1 位、ベクトルで 2 位の `c1` が先頭になりました。3 つ以上の順位や定数の変更には `vector.rrf(rankings, constant, limit)` を使います。

文字数で区切る `chunk_chars`、空白区切りの語数で区切る `chunk_words`、見出しや空行などの区切り文字列で区切る `chunk_separator` もあります。どれも重なりの量を指定でき、重なりが大きさ以上だと `Err` になります。

## 近似検索に切り替えて保存する

件数が多い場合は HNSW グラフによる近似検索の `HnswIndex` を使います。メソッドは `Index` と同じです。`seed` で各ノードの層が決まるため、同じ入力からは常に同じグラフができます。

```shiki
import std.vector

fn show(hits: Array[vector.SearchHit]) -> String {
  hits.iter().map(fn(h: vector.SearchHit) { h.id + " " + h.score.to_fixed(3).unwrap_or("?") }).collect().join(", ")
}

fn main() -> Result[Unit, String] effects { Console } {
  let ids = ["red", "orange", "green", "blue"]
  let rows = [[1.0, 0.0, 0.0], [0.9, 0.5, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
  let config = vector.HnswConfig { m: 8, ef_construction: 32, ef_search: 16, seed: 7 }
  let approx = vector.hnsw(3, vector.L2, config)?.add_batch(ids, rows)?
  let exact = vector.index(3, vector.L2)?.add_batch(ids, rows)?
  println(show(approx.search([1.0, 0.2, 0.0], 2)?))
  println(show(exact.search([1.0, 0.2, 0.0], 2)?))

  let saved = approx.remove("orange")?.to_json()?
  let loaded = vector.hnsw_from_json(saved)?
  println(show(loaded.search([1.0, 0.2, 0.0], 2)?))
  println(vector.hnsw_from_json(saved.replace("\"dim\":3", "\"dim\":2")))
  Ok(())
}
```

```text title="実行結果"
red -0.200, orange -0.316
red -0.200, orange -0.316
red -0.200, green -1.281
Err("vector data does not match ids and dimension")
```

`hnsw_config(seed)` の既定は `m = 16`、`ef_construction = 64`、`ef_search = 64` です。`search_ef(query, k, ef)` で `ef` を大きくすると、時間をかけて厳密な結果に近づけられます。`remove` したノードは経路として残るため、削除が増えたら `compact()` で作り直してください。

`to_json` の結果は `Fs.write_text` などで保存できます。`from_json` と `hnsw_from_json` は形式名と版、次元と件数、id の重複、リンク先の範囲などを検査し、壊れたデータを `Err` にします。JSON の読み書きは 4 MiB までです。値は永続的で、`add` と `remove` は新しい索引を返します。まとめて登録するときは `add_batch` を使うとコピーが 1 回で済みます。

## 埋め込みから生成までをつなぐ

`Ai.embed_batch` は最大 256 件の文章を 1 回の要求で埋め込み、入力と同じ順の `Array[Array[F64]]` を返します。統合した候補を `Ai.rerank` で並べ替え、上位の塊を根拠として `Ai.generate` に渡します。

```shiki
import std.vector

async fn ask(question: String, manual: String) -> Result[String, String] effects { Async, LLM, Network } {
  // 1. 文の境界で分割し、前の塊の最後の 1 文を次の塊に重ねる
  let texts = vector.texts(vector.chunk_sentences(manual, 400, 1)?)
  let ids = (0..<texts.len()).map(fn(i: Int) { "chunk-" + i.to_string() }).collect()

  // 2. まとめて埋め込み、ベクトルと BM25 の索引を作る
  let rows = (await Ai.embed_batch(texts))?
  let dense = vector.hnsw(rows[0].len(), vector.Cosine, vector.hnsw_config(2026))?.add_batch(ids, rows)?
  let keywords = vector.bm25(vector.bm25_options())?.add_batch(ids, texts)?

  // 3. 質問を埋め込み、2 つの順位を RRF で統合する
  let query = (await Ai.embed(question))?
  let fused = vector.hybrid_search(dense.search(query, 8)?, keywords.search(question, 8)?, 8)?
  let mut candidates: Array[String] = []
  for hit in fused {
    let i = ids.index_of(hit.id).ok_or("unknown chunk")?
    candidates = candidates.push(texts[i])
  }

  // 4. 再順位付けで上位 3 件に絞り、根拠として生成に渡す
  let ranked = (await Ai.rerank(question, candidates))?
  let mut context: Array[String] = []
  for pair in ranked.iter().take(3).collect() { context = context.push(candidates[pair.0]) }
  let prompt = "次の資料だけを根拠に答えてください。\n\n" + context.join("\n---\n") + "\n\n質問: " + question
  await Ai.generate(prompt)
}

async fn main() effects { Async, LLM, Network, Console } {
  println(await ask("ネットワークの許可は必要？", "Shiki は効果を型で検査します。ネットワークには許可が必要です。"))
}
```

```text title="実行結果"
Err("permission denied: Ai.embed_batch")
```

権限を設定していないため、最初の外部アクセスで止まります。実行するには [AI サービスのポリシー](../ai-services/) の `ai_embed`、`ai_rerank`、`ai` と `network` を設定してください。`Ai.embed_batch` は要求本文全体を 64 KiB に制限し、応答の件数・`index` の重複・次元の一致を検査します。大量の塊は 256 件以下ずつに分け、応答が大きい場合はポリシーの `receive_limit` を引き上げます。

資料の内容はプログラムが選んで送ります。検索で見つかった塊が正しい根拠かどうかは保証されないため、回答とあわせて `Chunk` の `start`・`end` を使って出典を示すと確かめやすくなります。
