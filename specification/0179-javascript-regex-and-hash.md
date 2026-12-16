# ADR 0179 — JavaScript で `std.regex` と `std.hash` をインタプリタと同じ意味で動かす

採用。対象は JavaScript の出力（`crates/shiki-cli/src/backend/javascript`）。言語の意味、構文、予約語、演算子、prelude の名前、ほかのターゲットは変えない。Issue #221 の残りのうち、正規表現とハッシュに対応する。

```shiki
import std.hash
import std.regex

fn main() -> Result[Unit, String] effects { Console } {
  println(regex.find_all("(a|)*b|\\b\\w", "aab xy 日本")?)
  println(regex.replace_all_expand("(?<y>\\d{4})-(?<m>\\d\\d)", "2024-07", "${m}/$y")?)
  println(hash.digest_hex(hash.Blake3, [1, 2, 3])?)
  let h = hash.hasher(hash.Sha256).update_text("日本")?
  println(h.finish_hex()?)
  Ok(())
}
```

```text title="実行結果（インタプリタと JavaScript で同じ）"
["aab", "x", "日"]
07/2024
b177ec1bf26dfb3b7010d473e6d44713b29b765b99c6e60ecbfae742de496543
cf2abf0c5be326cb922a70f8163f91079c4d9aa8655c60ead89ad545c9de2e92
```

## 背景

インタプリタの `std.regex` は Rust の `regex` クレート（`size_limit` と `dfa_size_limit` は 1 MiB、入れ子は 64 段）の意味で動く。JavaScript の `RegExp` とは、空文字列に一致しうる部分の繰り返し（`(a|)*`）、繰り返しの中の捕獲（JavaScript は繰り返しごとに捕獲を消す）、`\w`・`\b`・`\s` の範囲、大文字と小文字の同一視、`(?x)`・`(?R)`・`(?U)`・`(?-u)` などのフラグ、`\p{…}` の名前の正規化、文字クラスの集合演算、置換テンプレートの `$1x` の解釈、パターンの大きさの上限とエラーの文言が異なる。単純に `RegExp` へ置き換えると、同じプログラムがターゲットによって異なる結果を返す。

`std.hash` の `Hasher` は途中の状態を値として持ち運ぶため、状態の形式もインタプリタと一致させる必要がある。

## 決定

- **正規表現の構文と意味**: `regex.mjs` に `regex-syntax` の構文解析と HIR への変換を移植する。フラグ、名前付きグループ、`{n,m}` の空白、`\b{start}` などの境界、Unicode のプロパティ（UAX #44 の名前の正規化、一般カテゴリー・文字体系・文字体系拡張・真偽値プロパティ）、`-u` での非 ASCII の拒否、`{0}` の繰り返しで消える捕獲の番号付け、大きさの見積もりと上限をインタプリタと同じにする。どの不正なパターンも `invalid or oversized regex` になる。
- **実行**: JavaScript の `RegExp`（`v` フラグ）で同じ結果になるパターンはそのまま実行する。空文字列に一致しうる部分の上限なしの繰り返しや、捕獲を含む空になりうる有限の繰り返しなど、意味が異なりうるパターンは、Rust と同じ形の Thompson NFA を作り、最左優先の Pike VM で実行する。繰り返しの中の捕獲は、`RegExp` が見つけた一致の位置から Pike VM で捕獲だけを求め直す。空の一致の後は 1 文字進め、直前の一致の終わりと同じ位置の空の一致は飛ばす（`find_iter` と同じ）。V8 がサロゲートペアの途中に一致を報告する場合は、次のコードポイントの境界から探し直す。
- **位置と上限**: 位置は Unicode スカラー値と UTF-8 のバイトの両方で返し、入力・出力・一致の件数の上限、置換テンプレートと `capture`・`capture_named` のエラーの文言はインタプリタの `pattern.rs` と同じにする。コンパイル済みのパターンは 64 件まで保持する。
- **対応しないプロパティ**: `Age`・`Grapheme_Cluster_Break`・`Sentence_Break`・`Word_Break` と、JavaScript の `RegExp` が扱えない真偽値プロパティ（`Other_Alphabetic` など）は、実行時の内部エラーにする。黙って別の集合に置き換えることはしない。
- **ハッシュ**: `digest.mjs` に MD5・SHA-1・SHA-256・SHA-512・SHA3-256・SHA3-512・BLAKE3（鍵付き、鍵の導出、XOF）・XXH64・XXH3-128（シード付き、逐次入力のバッファの扱いを含む）・SipHash-2-4・HMAC・CRC32 を実装する。`Hasher` の状態のバイト列はインタプリタの `digest.rs` と同じ配置で、不正な状態は `invalid hasher state`、入力の総量の上限、HMAC の対象外のアルゴリズムの文言も同じにする。64 ビットの演算には `BigInt` を使う。

## 制限

- `v` フラグを使うため、Node.js 20 以降か同等のブラウザが必要。
- Unicode の版が JavaScript エンジンとインタプリタで異なる文字では、プロパティの判定が異なることがある。
- パターンの大きさの上限は、64 ビットのインタプリタの NFA の大きさを見積もって判定する。上限のすぐ近くでは、まれに判定が異なることがある。インタプリタ自体も、ポインタの幅が 32 ビットの WASM では NFA が小さくなるため上限の位置が変わる（`\w{21}` は 64 ビットでは大きすぎ、WASM では受理される）。
- `RegExp` で実行するパターンはバックトラックで動くので、Rust の線形時間の保証はない。Pike VM で実行するパターンは大きな入力ではインタプリタより遅い。
- ハッシュは大きな入力でインタプリタより遅い（512 KiB の入力で約 1.4 倍）。

## 互換性

これまで `SHK-B001` だったプログラムが JavaScript でビルドできるようになる。ほかのターゲットの出力は変わらない。`shiki compat` の結果は変わらない。

## 試験

適合試験 `std-regex-engine`・`std-regex-json`・`std-hash-digests` を、インタプリタ・ネイティブ・WASM と JavaScript で照合する。適合試験のパターンの大きさは上限から十分に離し、上限のちょうどの位置は `javascript.rs` の `regex_size_limit_matches_the_interpreter` で 64 ビットのインタプリタと照合する。開発時には、乱数で作った数万件のパターンと 15 種類の入力の `find_all_spans`・`captures_all`・`split`・`replace_all_expand`、構文の乱択による 1 万件以上のパターンの受理・拒否、各アルゴリズムの 0〜5,000 バイトと 512 KiB の入力・逐次入力の分割・シード・鍵でも出力の一致を確かめた。
