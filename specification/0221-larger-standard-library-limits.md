# ADR 0221 — 標準ライブラリの入力上限を引き上げ、`serde.parse_json` をホストで読む

採用。対象は `std.serde.parse_json`、`Json`・`Csv` の純粋な変換の上限（[ADR 0016](0016-data-exchange.md)、[ADR 0078](0078-json-codec.md)、[ADR 0079](0079-csv-stream.md)）、`std.bytes` などが 1 回に扱うバイト列の上限、`Array.filled`・`Array.from_fn` の長さ（[ADR 0115](0115-collection-and-numeric-api-additions.md)）。構文、予約語、演算子、prelude の名前、型は変えない。

```shiki
import std.serde

fn main() effects { Console } {
  let row = "{\"id\":1,\"tags\":[1.5,true,null]}"
  let text = "[" + [row].iter().cycle().take(40000).collect().join(",") + "]"
  println(text.byte_len())                                    // 1280001
  println(serde.get_path(serde.parse_json(text).unwrap(), "/39999/tags/0"))
  println(Array.filled(16777216, 0).len())                    // 16777216
}
```

```text title="実行結果"
1280001
Ok(Some(Float(1.5)))
16777216
```

## 背景

LangArena の移植（`benchmarks/langarena`）を `run.js` の大きさで動かすと、次の上限で止まった。

- Json::ParseDom は 925,542 バイトの文書を `serde.parse_json` で読む。`parse_json` は Shiki で書いた読み取りで、256 KiB を超える入力を `Err("JSON input exceeds 256 KiB")` で拒否し、型付きの `Json.decode`（4 MiB）より狭かった。速度も 232 KB でインタプリタ上 0.9 秒かかった。
- CSV::Parse は 7,530,000 バイトの CSV を `Csv.records` で読む。上限は 4 MiB だった。
- Json::ParseMapping は約 225,000 個の値を読み、`Json.decode_lenient` の 262,144 個に近い。
- `std.bytes.utf8` は 524,288 バイトまでで、移植は長い文字列を分割してハッシュしていた。
- `Array.filled` と `Array.from_fn` は 1,048,576 要素までで、移植は大きな配列を範囲の `collect` で作っていた。範囲の `collect` と `push` には長さの上限がない。

## 決定

### 上限

| 対象 | 従来 | 本決定 |
| --- | ---: | ---: |
| `Json.*`・`Csv.*` の純粋な変換の入力と出力 | 4 MiB | 16 MiB |
| 1 回の読み込みの JSON の値・CSV のセル | 262,144 個 | 1,048,576 個 |
| `serde.parse_json` の入力 | 256 KiB | 16 MiB、1,048,576 個、入れ子 64 段 |
| 1 回の呼び出しのバイト列（`std.bytes`、`std.hash`、`std.compress`、画像、`Fs.read_bytes` など） | 512 KiB（Wasm 64 KiB） | 16 MiB（Wasm 1 MiB） |
| `Array.filled`・`Array.from_fn` の長さ | 1,048,576 | 16,777,216（2^24） |

- 16 MiB は `std.regex` が 1 回に扱う対象の文字列の上限（[ADR 0179](0179-javascript-regex-and-hash.md)、Wasm では 1 MiB）と同じで、標準ライブラリがすでに 1 回で受け取る最大の文字列である。バイト列の上限の 2^24 バイトは `Array.filled` の 2^24 要素とそろえ、`Array.filled(n, 0)` で作ったバッファーをそのまま `Bytes.*` に渡せる。
- 値とセルの数は入力の大きさと同じ 4 倍にした。JSON の値の数は、ADR 0078 のとおり読み飛ばす値と省略した `Option` も数える。
- 変えないもの：TOML と YAML の変換（4 MiB、[ADR 0027](0027-data-time.md)）、`std.data` の表（1,048,576 セル）、CSV の 1 レコードのセル数（65,536）、ファイルの `file_limit` の既定（4 MiB）、`repeat` などが作る文字列（1 MiB）、`std.template` や `std.archive` など各モジュールが独自に持つ上限。
- 上限の扱いは従来と同じで、超えた入力は `Err`（`input exceeds 16 MiB`、`too many values`、`byte limit exceeded`）、範囲外の長さは `SHK-R007`「invalid array length: expected 0..=16777216」になる。JavaScript への変換も同じ上限と文言を使う。

### `serde.parse_json` をホストで読む

`std.serde` の `parse_json(text)` は組み込みの `Json.parse_value(text) -> Result[std.serde.Value, String]` を呼ぶ。RFC 8259 の JSON を読み、従来の Shiki の実装と同じ `Value` を作る。`Int` に収まる整数は `Int`、ほかの数は `Float`、文字列は `Text`、配列は `List`、オブジェクトは出現順の `Object` で、重複したキーは閉じ括弧の位置で、文書の順に最初の重複を報告する。誤りの文言も従来と同じで（`unexpected end of JSON input`、`expected ',' or ']' in JSON array`、`JSON byte 7: missing low surrogate` など）、増えるのは値の数の `too many values` と大きさの `JSON input exceeds 16 MiB` である。

読み取りは Rust（`standard/serde.rs`。インタプリタ、ネイティブの実行時、Wasm で共有する）と JavaScript（`serde.mjs`）に実装する。`Json.parse_value` の結果の型は `std.serde` の列挙型なので、`std.serde` を読み込まずに呼ぶと `SHK-N001` で、`import std.serde` と `serde.parse_json` を案内する。

### 安全である理由

どの上限も、1 回の呼び出しが確保するメモリを入力の大きさの定数倍に抑える。

- 16 MiB の JSON は値が 1,048,576 個までで、値 1 個あたりの表現（数十バイト）と文字列の中身（入力の大きさ以下）を合わせて数百 MiB に収まる。入れ子は 64 段までで、再帰の深さも有界である。CSV のセルも同じ数で、中身は入力の大きさ以下である。
- 16 MiB のバイト列は、インタプリタの詰めた配列で 1 要素 8 バイト、128 MiB である。
- `Array.filled` の 2^24 要素は、スカラーなら同じく詰めた配列（128 MiB）で、それ以外は同じ値を共有する 2^24 個の参照である。範囲の `collect` や `push` はこれより大きな配列を作れるので、この上限は実行時が保持できる大きさより小さい。上限の目的は、信頼できない `n`（`Int.MAX` など）で確保に失敗してプロセスが止まる代わりに `SHK-R007` にすることで、その目的は保たれる。
- Wasm のバイト列は 1 MiB に留め、Playground の 64 MiB の線形メモリ（[ADR 0003](0003-modules-traits-playground.md)）で詰めた配列 8 MiB に収まる。Playground の入力と出力は 64 KiB なので、外から 16 MiB の JSON が届くことはない。
- `Array.filled` の長さはどの実行先でも 2^24 とし、同じプログラムが実行先によって `SHK-R007` になったりならなかったりしないようにする。Playground では 2^24 要素の配列（128 MiB）が線形メモリに収まらず、ほかの大きな確保と同じくメモリ不足で実行が止まる。上限より手前で止まるだけで、確保の大きさは有界である。

## 検討した代案

- 上限をなくし、メモリだけで制限する。範囲の `collect` と同じになるが、信頼できない入力で確保に失敗するとプロセスごと止まる。標準ライブラリは 1 回の呼び出しを有界にする方針（ADR 0016）なので採らない。
- `file_limit` の最大値（64 MiB）にそろえる。ファイル 1 個の上限と 1 回の変換の上限は別のもので、`std.regex` より大きくする理由がない。
- `Json.decode[serde.Value]` で読む。`Value` は列挙型なので型付きの変換では `{"Int": 1}` の形になり、素の JSON を読む `parse_json` とは意味が違う。変換の規則を変えると既存の往復が壊れる。
- 文字列から CSV を 1 レコードずつ読む API を加える。ファイルには `csv.open` と `csv.next` がある（ADR 0079）。16 MiB で `run.js` の CSV は収まり、新しい API は要らない。

## 互換性

これまで上限で `Err` や `SHK-R007` になっていた大きさの入力が成功する。上限の文言は `4 MiB` から `16 MiB`、`0..=1048576` から `0..=16777216` に変わる。

次の記述は、この決定で置き換える。

- ADR 0115 の「`Array.filled(n, x)` と `Array.from_fn(n, f)` は長さ `0..=1048576` を受け付け」。
- ADR 0016 と ADR 0079 の「入力と出力は 4 MiB、値・セルは 262,144 個」、ADR 0078 の「1 回の読み込みで 262,144 個」と「入力全体の 4 MiB」。
- [ADR 0039](0039-javascript.md) の「Byte arrays are also capped at 512 KiB」と、[ADR 0076](0076-email.md) の `Bytes.*` の 1 回あたりの上限（ネイティブ 512 KiB、Wasm 64 KiB）。`std.email` の 60000 バイトごとの分割は Wasm のために残す。

## 試験

- `crates/shiki-interpreter/tests/stdlib_limits.rs`：1.5 MB の文書の `parse_json` と構築子で作った値との一致、値の数と 16 MiB の上限、`std.serde` なしの `Json.parse_value`、5.76 MB の `Csv.records`、16 MiB の `bytes.utf8` と 1 バイト超え、`Array.filled` の 2^24 と範囲外。
- `tests/conformance/serde-parse-json.shiki`：数値・文字列・入れ子・重複キーと誤りの文言（従来の Shiki の実装の出力をそのまま期待値にした）。JavaScript とも比べる。
- `crates/shiki-interpreter/tests/codecs.rs` の上限の試験（`lenient_json_skips_only_well_formed_bounded_values`、`pretty_json_stops_at_the_byte_budget_while_indenting`、`serde_json_encode_enforces_cumulative_byte_limit`）は新しい上限の境界に合わせた。`crates/shiki-interpreter/tests/file_lines.rs` の `Fs.read_bytes` は、`file_limit` 内の 4 MB のファイルを読めるようになったことと、`file_limit` を 32 MiB にしてもバイト列は 16 MiB を超えると `Err("byte limit exceeded")` になることを確かめる。`crates/shiki-interpreter/tests/formats.rs` の `SciFormat.pack` は 65,537 個の 8 バイトの値（524,296 バイト）が従来のバイト列の上限で `Err` になることを確かめていた。いまは 1 回の呼び出しの要素の上限（1,048,576 個、8 MiB）が先に効くので、65,537 個と 1,048,576 個が成功し、1,048,577 個が `element limit` で `Err` になることを確かめる。
