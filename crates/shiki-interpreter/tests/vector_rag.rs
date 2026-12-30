//! std.vector: vector math, exact and HNSW indexes, chunking, BM25, rank
//! fusion and persistence, plus a loopback RAG pipeline over Ai.embed_batch.
use super::support_http as http;

use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::{io::ErrorKind, net::TcpListener};

fn run_with(source: &str, policy: &Policy) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run_with(&mut output, policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn run(source: &str) -> String {
    run_with(source, &Policy::default()).unwrap()
}

fn verify(source: &str) {
    assert_eq!(run(source), "");
}

#[test]
fn std_vector_is_pure_portable_shiki() {
    let source = r#"
import std.vector

fn main() {
  let ix = vector.index(2, vector.Cosine).unwrap().add("a", [1.0, 0.0]).unwrap()
  let _ = ix.search([1.0, 1.0], 1).unwrap()
  let h = vector.hnsw(2, vector.L2, vector.hnsw_config(1)).unwrap().add("a", [1.0, 0.0]).unwrap()
  let _ = vector.hnsw_from_json(h.to_json().unwrap()).unwrap()
  let _ = vector.chunk_sentences("一文目。二文目。", 8, 1).unwrap()
  let bm = vector.bm25(vector.bm25_options()).unwrap().add("d", "東京の天気").unwrap()
  let _ = vector.hybrid_search(bm.search("天気", 1).unwrap(), [], 1).unwrap()
}
"#;
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(
        checked.runtime_features().is_empty(),
        "{:?}",
        checked.runtime_features()
    );
    assert_eq!(run(source), "");
}

#[test]
fn vector_math_validates_dimensions_and_handles_edge_cases() {
    verify(
        r#"
import std.vector
import std.test

fn main() {
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  assert vector.dot([1.0, 2.0, 3.0], [4.0, -5.0, 6.0]).unwrap() == 12.0
  assert vector.l2_squared([1.0, 2.0], [4.0, 6.0]).unwrap() == 25.0
  assert vector.l2([1.0, 2.0], [4.0, 6.0]).unwrap() == 5.0
  assert vector.norm([3.0, 4.0]).unwrap() == 5.0
  // Scaling keeps the norm finite where the squares overflow.
  assert test.approx_eq(vector.norm([3e200, 4e200]).unwrap() / 1e200, 5.0, 1e-12)
  assert test.approx_eq(vector.l2([1e200], [-1e200]).unwrap() / 1e200, 2.0, 1e-12)
  let u = vector.normalize([3.0, 4.0]).unwrap()
  assert test.approx_eq(u[0], 0.6, 1e-15) && test.approx_eq(u[1], 0.8, 1e-15)
  assert test.approx_eq(vector.norm(vector.normalize([1e-300, 1e-300]).unwrap()).unwrap(), 1.0, 1e-15)
  assert vector.cosine([1.0, 0.0], [0.0, 1.0]).unwrap() == 0.0
  assert test.approx_eq(vector.cosine([1.0, 1.0], [2.0, 2.0]).unwrap(), 1.0, 1e-15)
  assert test.approx_eq(vector.cosine([1.0, 0.0], [-3.0, 0.0]).unwrap(), -1.0, 1e-15)
  assert vector.cosine([1e300, 1e300], [1e300, 1e300]).unwrap() <= 1.0
  // Zero vectors: cosine is 0, normalize fails.
  assert vector.cosine([0.0, 0.0], [1.0, 2.0]).unwrap() == 0.0
  assert vector.normalize([0.0, 0.0]).is_err()
  // Dimensions and finiteness are validated.
  assert vector.dot([], []).is_err()
  assert vector.dot([1.0], [1.0, 2.0]).is_err()
  assert vector.cosine([1.0, nan], [1.0, 1.0]).is_err()
  assert vector.l2([inf], [1.0]).is_err()
  assert vector.norm([nan]).is_err()
  // Overflowing results are errors rather than infinities.
  assert vector.dot([1e300], [1e300]).is_err()
  assert vector.l2_squared([1e300], [-1e300]).is_err()
  assert vector.l2([1.7e308], [-1.7e308]).is_err()
  let mut big: Array[F64] = []
  for i in 0..<8193 { big = big.push(1.0) }
  assert vector.norm(big).is_err()
  assert vector.norm(big.slice(0, 8192).unwrap()).is_ok()
}
"#,
    );
}

#[test]
fn exact_index_searches_removes_and_breaks_ties_by_id() {
    verify(
        r#"
import std.vector
import std.test

fn ids(hits: Array[vector.SearchHit]) -> Array[String] {
  hits.iter().map(fn(h: vector.SearchHit) { h.id }).collect()
}

fn main() {
  assert vector.index(0, vector.Dot).is_err()
  assert vector.index(8193, vector.Dot).is_err()
  let empty = vector.index(2, vector.Cosine).unwrap()
  assert empty.is_empty() && empty.search([1.0, 0.0], 3).unwrap().is_empty()

  let ix = empty.add_batch(["east", "north", "diag", "west"], [[1.0, 0.0], [0.0, 2.0], [3.0, 3.0], [-1.0, 0.0]]).unwrap()
  assert ix.len() == 4 && ix.contains("diag") && !ix.contains("south")
  let hits = ix.search([1.0, 0.2], 3).unwrap()
  assert ids(hits) == ["east", "diag", "north"]
  assert hits[0].score > hits[1].score && hits[1].score > hits[2].score
  assert test.approx_eq(ix.get("diag").unwrap()[0], 0.7071067811865475, 1e-15)
  // k larger than the index returns every vector.
  assert ix.search([1.0, 0.0], 100).unwrap().len() == 4
  assert ix.search([1.0, 0.0], 0).is_err()
  assert ix.search([1.0, 0.0, 0.0], 1).is_err()
  assert ix.search([0.0, 0.0], 1).is_err()

  // Ties are ordered by id whatever the insertion order.
  let tie = vector.index(1, vector.Dot).unwrap().add_batch(["b", "c", "a"], [[2.0], [2.0], [2.0]]).unwrap()
  assert ids(tie.search([1.0], 3).unwrap()) == ["a", "b", "c"]
  assert ids(tie.search([1.0], 2).unwrap()) == ["a", "b"]

  // L2 scores are negated distances: higher is closer.
  let l2 = vector.index(2, vector.L2).unwrap().add_batch(["o", "far", "near"], [[0.0, 0.0], [3.0, 4.0], [1.0, 0.0]]).unwrap()
  let near = l2.search([0.0, 0.0], 3).unwrap()
  assert ids(near) == ["o", "near", "far"]
  assert near[0].score == 0.0 && near[2].score == -5.0

  // Distances whose squares overflow still rank, and agree with vector.l2.
  let huge_ids = ["origin", "mid", "far"]
  let huge = [[0.0, 0.0], [1e200, 0.0], [3e200, 4e200]]
  let wide = vector.index(2, vector.L2).unwrap().add_batch(huge_ids, huge).unwrap()
  let wide_hits = wide.search([0.0, 0.0], 3).unwrap()
  assert ids(wide_hits) == ["origin", "mid", "far"]
  assert wide_hits[1].score == 0.0 - vector.l2([1e200, 0.0], [0.0, 0.0]).unwrap()
  assert wide_hits[1].score == -1e200
  assert test.approx_eq(wide_hits[2].score / 1e200, -5.0, 1e-12)
  let wide_h = vector.hnsw(2, vector.L2, vector.hnsw_config(3)).unwrap().add_batch(huge_ids, huge).unwrap()
  assert wide_h.search([0.0, 0.0], 3).unwrap() == wide_hits
  assert wide_h.search([2.9e200, 4e200], 1).unwrap()[0].id == "far"
  // A difference beyond F64 is an error, as in vector.l2.
  let edge = vector.index(1, vector.L2).unwrap().add("max", [1.7e308]).unwrap()
  assert vector.l2([1.7e308], [-1.7e308]).is_err()
  assert edge.search([-1.7e308], 1).is_err()

  // Invalid entries leave the index unchanged: batches are all or nothing.
  assert ix.add("east", [1.0, 1.0]).is_err()
  assert ix.add("", [1.0, 1.0]).is_err()
  assert ix.add("zero", [0.0, 0.0]).is_err()
  assert ix.add("short", [1.0]).is_err()
  assert ix.add_batch(["x", "x"], [[1.0, 0.0], [0.0, 1.0]]).is_err()
  assert ix.add_batch(["x", "y"], [[1.0, 0.0], [0.0 / 0.0, 1.0]]).is_err()
  assert ix.add_batch(["x"], []).is_err()
  assert vector.index(2, vector.Dot).unwrap().add("zero", [0.0, 0.0]).is_ok()

  // Removal swaps the last row in and keeps the original intact.
  let removed = ix.remove("east").unwrap()
  assert removed.len() == 3 && ix.len() == 4
  assert ids(removed.search([1.0, 0.0], 4).unwrap()) == ["diag", "north", "west"]
  assert removed.ids() == ["west", "north", "diag"]
  assert removed.remove("east").is_err()
  let again = removed.add("east", [5.0, 0.0]).unwrap()
  assert ids(again.search([1.0, 0.0], 1).unwrap()) == ["east"]
  let mut drained = again
  for id in again.ids() { drained = drained.remove(id).unwrap() }
  assert drained.is_empty() && drained.search([1.0, 0.0], 2).unwrap().is_empty()
}
"#,
    );
}

#[test]
fn hnsw_sparse_visits_survive_collisions_and_growth() {
    // Stride 128 collides in the initial table. A cycle visits every row,
    // crossing multiple growth thresholds before returning to the entry.
    let n = 1025;
    let doc = json!({
        "format": "shiki-vector", "version": 1, "kind": "hnsw", "metric": "l2",
        "dim": 1, "m": 4, "ef_construction": 8, "ef_search": n,
        "seed": 1, "state": 1, "entry": 0, "top": 0,
        "ids": (0..n).map(|i| i.to_string()).collect::<Vec<_>>(),
        "vectors": vec![1.0; n], "levels": vec![0; n], "deleted": vec![false; n],
        "links": (0..n).map(|i| [(i + 128) % n]).collect::<Vec<_>>(),
    });
    verify(&format!(
        r#"import std.vector
fn main() {{
  let ix = vector.hnsw_from_json({:?}).unwrap()
  let hits = ix.search([1.0], 1025).unwrap()
  assert hits.len() == 1025 && hits[0].id == "0"
  for i in 1..<hits.len() {{ assert hits[i - 1].id < hits[i].id }}
}}"#,
        doc.to_string()
    ));
}

#[test]
fn hnsw_matches_exact_search_with_high_recall_and_is_reproducible() {
    verify(
        r#"
import std.vector
import std.random

fn rows(seed: Int, n: Int, dim: Int) -> Array[Array[F64]] {
  let xs = random.normal(seed, n * dim, 0.0, 1.0).unwrap()
  (0..<n).map(fn(i: Int) { xs.slice(i * dim, i * dim + dim).unwrap() }).collect()
}

fn recall(metric: vector.Metric) -> F64 {
  let n = 150
  let dim = 8
  let data = rows(7, n, dim)
  let ids = (0..<n).map(fn(i: Int) { "v" + i.to_string() }).collect()
  let exact = vector.index(dim, metric).unwrap().add_batch(ids, data).unwrap()
  let config = vector.HnswConfig { m: 8, ef_construction: 48, ef_search: 32, seed: 2026 }
  let approx = vector.hnsw(dim, metric, config).unwrap().add_batch(ids, data).unwrap()
  assert approx.len() == n
  let mut found = 0
  let queries = rows(99, 12, dim)
  for q in queries {
    let truth = exact.search(q, 10).unwrap()
    let got = approx.search(q, 10).unwrap()
    assert got.len() == 10
    for t in truth {
      if got.iter().any(fn(h: vector.SearchHit) { h.id == t.id }) { found += 1 }
    }
  }
  found.to_f64() / (10 * queries.len()).to_f64()
}

fn main() {
  assert recall(vector.Cosine) >= 0.9
  assert recall(vector.L2) >= 0.9

  // A seed fixes every level, so two builds are identical.
  let data = rows(3, 40, 4)
  let ids = (0..<40).map(fn(i: Int) { "n" + i.to_string() }).collect()
  let config = vector.HnswConfig { m: 4, ef_construction: 16, ef_search: 16, seed: 11 }
  let a = vector.hnsw(4, vector.Dot, config).unwrap().add_batch(ids, data).unwrap()
  let b = vector.hnsw(4, vector.Dot, config).unwrap().add_batch(ids, data).unwrap()
  assert a.to_json().unwrap() == b.to_json().unwrap()
  let mut one_by_one = vector.hnsw(4, vector.Dot, config).unwrap()
  for i in 0..<40 { one_by_one = one_by_one.add(ids[i], data[i]).unwrap() }
  assert one_by_one.to_json().unwrap() == a.to_json().unwrap()

  // The same API as the exact index, including removal and errors.
  let q = data[5]
  let exact = vector.index(4, vector.Dot).unwrap().add_batch(ids, data).unwrap()
  assert a.search_ef(q, 5, 40).unwrap() == exact.search(q, 5).unwrap()
  let gone = a.remove("n5").unwrap()
  assert gone.len() == 39 && gone.node_count() == 40 && !gone.contains("n5")
  assert !gone.search(q, 39).unwrap().iter().any(fn(h: vector.SearchHit) { h.id == "n5" })
  assert gone.search(q, 100).unwrap().len() == 39
  assert gone.remove("n5").is_err()
  assert a.add("n1", data[0]).is_err()
  assert a.search(q, 0).is_err()
  assert a.search_ef(q, 1, 0).is_err()
  assert a.search([1.0], 1).is_err()
  let compacted = gone.compact().unwrap()
  assert compacted.node_count() == 39
  assert compacted.search_ef(q, 5, 64).unwrap() == exact.remove("n5").unwrap().search(q, 5).unwrap()
  // Removing every vector leaves an empty but usable index.
  let mut drained = a
  for id in a.ids() { drained = drained.remove(id).unwrap() }
  assert drained.is_empty() && drained.search(q, 3).unwrap().is_empty()
  assert drained.add("fresh", q).unwrap().search(q, 3).unwrap()[0].id == "fresh"

  assert vector.hnsw(4, vector.Dot, vector.HnswConfig { m: 1, ef_construction: 16, ef_search: 16, seed: 0 }).is_err()
  assert vector.hnsw(4, vector.Dot, vector.HnswConfig { m: 8, ef_construction: 4, ef_search: 16, seed: 0 }).is_err()
  assert vector.hnsw(4, vector.Dot, vector.HnswConfig { m: 8, ef_construction: 16, ef_search: 0, seed: 0 }).is_err()
}
"#,
    );
}

#[test]
fn chunking_handles_japanese_and_english_with_overlap() {
    assert_eq!(
        run(r#"
import std.vector

fn main() -> Result[Unit, String] effects { Console } {
  let ja = "吾輩は猫である。名前はまだ無い。\nどこで生れたかとんと見当がつかぬ！何でも薄暗い所で泣いていた？「本当に。」と彼は言った。"
  for s in vector.sentences(ja)? { println((s.start, s.end, s.text)) }
  println(vector.texts(vector.chunk_sentences(ja, 20, 1)?))
  println(vector.texts(vector.chunk_sentences(ja, 40, 1)?))
  let en = "Shiki checks effects. Values cost 3.14 dollars! Is it fast? Yes.\nSee example.com today"
  println(vector.texts(vector.sentences(en)?))
  println(vector.texts(vector.chunk_chars("abcdefghij", 4, 1)?))
  println(vector.texts(vector.chunk_chars("日本語の文章を分割", 4, 2)?))
  println(vector.texts(vector.chunk_words("one two  three four five six seven", 3, 1)?))
  println(vector.texts(vector.chunk_separator("a\n\nbb\n\nccc\n\ndddd", "\n\n", 7, 1)?))
  println(vector.texts(vector.chunk_separator("一。二。三三三三三三", "。", 3, 0)?))
  let c = vector.chunk_chars("日本語abc", 4, 0)?
  println((c[1].start, c[1].end, c[1].text))
  println(vector.chunk_chars("", 3, 1)?.len())
  println(vector.chunk_words(" \n ", 3, 1)?.len())
  println(vector.chunk_chars("abc", 2, 2))
  println(vector.chunk_chars("abc", 0, 0))
  println(vector.chunk_separator("abc", "", 2, 0))
  println(vector.chunk_chars("ab".repeat(70000), 1, 0))
  Ok(())
}
"#),
        "(0, 8, \"吾輩は猫である。\")
(8, 16, \"名前はまだ無い。\")
(17, 34, \"どこで生れたかとんと見当がつかぬ！\")
(34, 48, \"何でも薄暗い所で泣いていた？\")
(48, 61, \"「本当に。」と彼は言った。\")
[\"吾輩は猫である。名前はまだ無い。\", \"どこで生れたかとんと見当がつかぬ！\", \"何でも薄暗い所で泣いていた？\", \"「本当に。」と彼は言った。\"]
[\"吾輩は猫である。名前はまだ無い。\\nどこで生れたかとんと見当がつかぬ！\", \"どこで生れたかとんと見当がつかぬ！何でも薄暗い所で泣いていた？\", \"何でも薄暗い所で泣いていた？「本当に。」と彼は言った。\"]
[\"Shiki checks effects.\", \"Values cost 3.14 dollars!\", \"Is it fast?\", \"Yes.\", \"See example.com today\"]
[\"abcd\", \"defg\", \"ghij\"]
[\"日本語の\", \"語の文章\", \"文章を分\", \"を分割\"]
[\"one two  three\", \"three four five\", \"five six seven\"]
[\"a\\n\\nbb\", \"bb\\n\\nccc\", \"dddd\"]
[\"一。二\", \"三三三\", \"三三三\"]
(4, 6, \"bc\")
0
0
Err(\"overlap must be in 0..size\")
Err(\"chunk size must be in 1..=65536\")
Err(\"separator must not be empty\")
Err(\"text yields more than 65536 chunks\")
"
    );
}

#[test]
fn bm25_ranks_japanese_and_english_and_rrf_fuses_rankings() {
    assert_eq!(
        run(r#"
import std.vector

fn ids(hits: Array[vector.SearchHit]) -> Array[String] {
  hits.iter().map(fn(h: vector.SearchHit) { h.id }).collect()
}

fn main() -> Result[Unit, String] effects { Console } {
  println(vector.tokenize("東京タワーに行った。Hello, World! ２０２４年", vector.Bigram))
  println(vector.tokenize("東京タワー Hello", vector.Unigram))
  println(vector.tokenize("  Hello, World! (test) 東京タワー ", vector.Whitespace))
  let docs = [
    "猫は日向で眠るのが好きです",
    "犬は散歩が好きです",
    "The quick brown fox jumps over the lazy dog",
    "A quick fox, a quick escape",
    "東京の天気は晴れ、大阪の天気は雨",
    "",
  ]
  let ids_in = ["neko", "inu", "fox1", "fox2", "tenki", "empty"]
  let bm = vector.bm25(vector.bm25_options())?.add_batch(ids_in, docs)?
  println(bm.len())
  println(ids(bm.search("猫", 3)?))
  println(ids(bm.search("好き", 3)?))
  println(ids(bm.search("天気", 3)?))
  println(ids(bm.search("quick fox", 3)?))
  println(ids(bm.search("QUICK", 3)?))
  println(bm.search("存在しない語", 3)?.len())
  let scores = bm.search("quick fox", 2)?
  println(scores[0].score > scores[1].score)
  let fewer = bm.remove("fox2")?
  println(ids(fewer.search("quick fox", 3)?))
  println((fewer.len(), fewer.contains("fox2"), bm.contains("fox2")))
  println(fewer.remove("fox2").is_err())
  println(bm.add("neko", "dup").is_err())
  println(bm.add_batch(["a", "b"], ["x"]).is_err())
  let tuned = vector.Bm25Options { k1: 1.2, b: 0.0, analyzer: vector.Whitespace }
  let ws = vector.bm25(tuned)?.add_batch(["a", "b"], ["red apple", "green apple pie"])?
  println(ids(ws.search("apple", 2)?))
  println(vector.bm25(vector.Bm25Options { k1: -1.0, b: 0.5, analyzer: vector.Bigram }).is_err())
  println(vector.bm25(vector.Bm25Options { k1: 1.0, b: 1.5, analyzer: vector.Bigram }).is_err())

  let dense = [
    vector.SearchHit { id: "a", score: 0.9 },
    vector.SearchHit { id: "b", score: 0.8 },
    vector.SearchHit { id: "c", score: 0.1 },
  ]
  let keyword = [vector.SearchHit { id: "c", score: 9.0 }, vector.SearchHit { id: "a", score: 3.0 }]
  let fused = vector.hybrid_search(dense, keyword, 3)?
  println(ids(fused))
  println(fused[0].score == 1.0 / 61.0 + 1.0 / 62.0)
  println(ids(vector.rrf([dense, keyword, keyword], 0, 2)?))
  println(ids(vector.rrf([[vector.SearchHit { id: "x", score: 1.0 }, vector.SearchHit { id: "x", score: 0.5 }]], 60, 5)?))
  println(vector.rrf([], 60, 3)?.len())
  println(vector.rrf([dense], -1, 3).is_err())
  println(vector.rrf([dense], 60, 0).is_err())
  Ok(())
}
"#),
        "[\"東\", \"東京\", \"京\", \"京タ\", \"タ\", \"タワ\", \"ワ\", \"ワー\", \"ー\", \"ーに\", \"に\", \"に行\", \"行\", \"行っ\", \"っ\", \"った\", \"た\", \"hello\", \"world\", \"２０２４\", \"年\"]
[\"東\", \"京\", \"タ\", \"ワ\", \"ー\", \"hello\"]
[\"hello\", \"world\", \"test\", \"東京タワー\"]
6
[\"neko\"]
[\"inu\", \"neko\"]
[\"tenki\"]
[\"fox2\", \"fox1\"]
[\"fox2\", \"fox1\"]
0
true
[\"fox1\"]
(5, false, true)
true
true
true
[\"a\", \"b\"]
true
true
[\"a\", \"c\", \"b\"]
true
[\"c\", \"a\"]
[\"x\"]
0
true
true
"
    );
}

#[test]
fn indexes_round_trip_through_json_and_reject_malformed_documents() {
    assert_eq!(
        run(r#"
import std.vector
import std.random

fn main() effects { Console } {
  let ix = vector.index(3, vector.Cosine).unwrap().add_batch(["猫", "dog", "\"quote\""], [[1.0, 0.0, 0.0], [0.1, 0.9, 0.3], [1e-300, -2.5e-310, 5e-324]]).unwrap()
  let text = ix.to_json().unwrap()
  let back = vector.from_json(text).unwrap()
  assert back.to_json().unwrap() == text
  assert back.ids() == ix.ids()
  assert back.search([1.0, 1.0, 0.0], 3).unwrap() == ix.search([1.0, 1.0, 0.0], 3).unwrap()
  assert vector.from_json(vector.index(4, vector.L2).unwrap().to_json().unwrap()).unwrap().is_empty()
  let flat_bad = [
    "",
    "{}",
    text.replace("shiki-vector", "other"),
    text.replace("\"version\":1", "\"version\":2"),
    text.replace("\"kind\":\"flat\"", "\"kind\":\"hnsw\""),
    text.replace("\"metric\":\"cosine\"", "\"metric\":\"manhattan\""),
    text.replace("\"dim\":3", "\"dim\":2"),
    text.replace("\"dim\":3", "\"dim\":0"),
    text.replace("\"dog\"", "\"猫\""),
    text.replace("\"dog\"", "\"\""),
    text.replace("\"ids\":[", "\"extra\":1,\"ids\":["),
    text.replace("[1.0,0.0,0.0", "[2.0,0.0,0.0"),
    text.replace("[1.0,0.0,0.0", "[1e999,0.0,0.0"),
    text.replace("\"vectors\":[", "\"vectors\":[0.0,"),
    text.substring(0, text.len() - 1).unwrap(),
  ]
  for bad in flat_bad { println(vector.from_json(bad).err().unwrap_or("accepted")) }
  // Deeply nested input fails in the bounded JSON decoder.
  assert vector.from_json("[".repeat(500000)).is_err()
  assert vector.hnsw_from_json("{\"links\":" + "[".repeat(500000)).is_err()
  assert vector.hnsw_from_json(text).is_err()

  let xs = random.normal(5, 30 * 3, 0.0, 1.0).unwrap()
  let ids = (0..<30).map(fn(i: Int) { "h" + i.to_string() }).collect()
  let data = (0..<30).map(fn(i: Int) { xs.slice(i * 3, i * 3 + 3).unwrap() }).collect()
  let config = vector.HnswConfig { m: 3, ef_construction: 8, ef_search: 8, seed: 9 }
  let h = vector.hnsw(3, vector.L2, config).unwrap().add_batch(ids, data).unwrap().remove("h4").unwrap()
  let hj = h.to_json().unwrap()
  let hb = vector.hnsw_from_json(hj).unwrap()
  assert hb.to_json().unwrap() == hj
  assert hb.len() == 29 && !hb.contains("h4") && hb.node_count() == 30
  assert hb.search(data[7], 5).unwrap() == h.search(data[7], 5).unwrap()
  // Loading resumes the same random sequence for later insertions.
  assert hb.add("new", [0.5, 0.5, 0.5]).unwrap().to_json().unwrap() == h.add("new", [0.5, 0.5, 0.5]).unwrap().to_json().unwrap()
  // A removed node may share its id with a live one.
  assert vector.hnsw_from_json(hj.replace("\"h4\"", "\"h6\"")).is_ok()
  let empty_h = vector.hnsw(2, vector.Dot, vector.hnsw_config(1)).unwrap().to_json().unwrap()
  assert vector.hnsw_from_json(empty_h).unwrap().is_empty()
  // This fixed seed makes node 0 the level-7 entry point with links
  // [[11, 22, 8, 6, 3, 7], [18, 6, 24], ...].
  let hnsw_bad = [
    hj.replace("\"m\":3", "\"m\":1"),
    hj.replace("\"m\":3", "\"m\":2"),
    hj.replace("\"ef_construction\":8", "\"ef_construction\":2"),
    hj.replace("\"state\":", "\"state\":-"),
    hj.replace("\"entry\":0", "\"entry\":2"),
    hj.replace("\"entry\":0", "\"entry\":30"),
    hj.replace("\"top\":7", "\"top\":6"),
    hj.replace("\"links\":[[11,", "\"links\":[[999,"),
    hj.replace("\"links\":[[11,", "\"links\":[[-1,"),
    hj.replace("\"links\":[[11,", "\"links\":[[0,"),
    hj.replace("[18,6,24]", "[18,6,1]"),
    hj.replace("\"links\":[[11,22,", "\"links\":[[11,11,"),
    hj.replace("\"links\":[[", "\"links\":[[],["),
    hj.replace("\"levels\":[7,", "\"levels\":[17,"),
    hj.replace("\"levels\":[7,", "\"levels\":[-1,"),
    hj.replace("\"levels\":[7,0,3", "\"levels\":[7,1,3"),
    hj.replace("\"deleted\":[", "\"deleted\":[true,"),
    hj.replace("\"h5\"", "\"h6\""),
    hj.replace("\"h4\"", "\"h6\"").replace("\"deleted\":[false,false,false,false,true", "\"deleted\":[false,false,false,false,false"),
    hj.replace("\"vectors\":[", "\"vectors\":[1e999,"),
    hj.replace("\"metric\":\"l2\"", "\"metric\":\"cosine\""),
    empty_h.replace("\"entry\":-1", "\"entry\":0"),
  ]
  for bad in hnsw_bad { println(vector.hnsw_from_json(bad).err().unwrap_or("accepted")) }
}
"#),
        "JSON byte 0: expected '{'
JSON byte 2: missing field dim
not a shiki-vector document
unsupported shiki-vector version
expected a flat index, found hnsw
unknown metric
vector data does not match ids and dimension
dimension must be in 1..=8192
duplicate vector id: 猫
id must have 1..=256 characters
JSON byte 40: unknown field \"extra\"
cosine index holds a non-unit vector
JSON byte 113: vectors: expected finite F64
vector data does not match ids and dimension
JSON byte 240: expected ','
hnsw m must be in 2..=64
hnsw node has too many links
hnsw ef_construction must be in m..=1024
invalid hnsw random state
invalid hnsw entry point
invalid hnsw entry point
invalid hnsw entry point
hnsw link out of range
hnsw link out of range
hnsw link out of range
hnsw link out of range
hnsw node links to the same neighbour twice
hnsw link table does not match levels
hnsw level out of range
hnsw level out of range
hnsw link table does not match levels
node tables differ in length
duplicate vector id: h6
duplicate vector id: h6
JSON byte 1206: vectors: expected finite F64
cosine index holds a non-unit vector
empty hnsw index has an entry point
"
    );
}

#[test]
fn rag_pipeline_embeds_chunks_in_one_batch_and_searches_them() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let policy: Policy = serde_json::from_value(json!({
        "network":[addr], "ai_embed":{"address":addr,"model":"fixture"}
    }))
    .unwrap();
    let replies = vec![
        r#"{"data":[{"index":0,"embedding":[1,0,0]},{"index":1,"embedding":[0,1,0]},{"index":2,"embedding":[0,0.6,0.8]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[0,1,0.1]}]}"#.into(),
    ];
    let server = http::serve(socket, replies, |path, body| {
        assert_eq!(path, "POST /v1/embeddings HTTP/1.1");
        assert_eq!(body["model"], "fixture");
    });
    let source = r#"
import std.vector

async fn answer(question: String) -> Result[Array[String], String] effects { Async, LLM, Network } {
  let doc = "猫は日向で眠る。犬は散歩が好きだ。雨の日は犬も家で眠る。"
  let chunks = vector.chunk_sentences(doc, 12, 0)?
  let texts = vector.texts(chunks)
  let ids = (0..<texts.len()).map(fn(i: Int) { "c" + i.to_string() }).collect()
  let rows = (await Ai.embed_batch(texts))?
  let dense = vector.index(rows[0].len(), vector.Cosine)?.add_batch(ids, rows)?
  let keywords = vector.bm25(vector.bm25_options())?.add_batch(ids, texts)?
  let q = (await Ai.embed(question))?
  let fused = vector.hybrid_search(dense.search(q, 3)?, keywords.search(question, 3)?, 2)?
  let mut out: Array[String] = []
  for hit in fused {
    for i in 0..<ids.len() {
      if ids[i] == hit.id { out = out.push(texts[i]) }
    }
  }
  Ok(out)
}

async fn main() effects { Async, LLM, Network, Console } {
  println(await answer("犬はいつ散歩する？"))
}
"#;
    assert_eq!(
        run_with(source, &policy).unwrap(),
        "Ok([\"犬は散歩が好きだ。\", \"雨の日は犬も家で眠る。\"])\n"
    );
    server.join().unwrap();
    assert_eq!(run(source), "Err(\"permission denied: Ai.embed_batch\")\n");
}
