# ADR 0241 — 文字列の CSV を 1 レコードずつ読む

採用。対象は `std.csv`（[ADR 0079](0079-csv-stream.md)）と、その下位の純粋な操作である。`Csv.records`、ファイルの逐次読み込み、ほかの変換の挙動と誤りの文言は変えない。新しい依存クレートは追加しない。

```shiki
import std.csv

fn widest(text: String) -> Result[Int, String] {
  let mut reader = csv.open_text(text, csv.options().with_header(false))?
  let mut most = 0
  loop {
    match csv.next_text(reader)? {
      Some((cells, next)) => {
        most = most.max(cells.len())
        reader = next
      }
      None => return Ok(most),
    }
  }
}

fn main() effects { Console } {
  println(widest("a,b\n\"c\nd\",e,f\n\n"))
}
```

```text title="実行結果"
Ok(3)
```

## 背景

ファイルの CSV は `csv.open` と `csv.next` で 1 レコードずつ読める（ADR 0079）。すでに文字列にある CSV を型なしのセルで読む方法は `Csv.records` だけで、全レコードのセルを 1 つの配列にする。LangArena の CSV::Parse は 7.5 MB の文字列をこれで読む。[ADR 0221](0221-larger-standard-library-limits.md) は入力の上限を 16 MiB に上げ、文字列を 1 レコードずつ読む API は「16 MiB に収まるので要らない」として加えなかった。

しかし、全レコードを配列にすると、入力の数倍のメモリを使う。25 万行・6.5 MB の CSV を `Csv.records` で読むと、インタープリターの最大メモリは 211 MB、ネイティブは 197 MB、JavaScript は 399 MB になる。ネットワークや別の変換から受け取った 16 MiB を超える文字列は読めない。

## 決定

- `std.csv` に `TextReader { header, options }`（`header` と `options` が `pub`）と、次の 2 つの純粋な関数を加える。
  - `open_text(text, opts) -> Result[TextReader, String]`：オプションを検査し、見出しがあれば読んで検査する。誤りは `open` と同じ文言である。
  - `next_text(reader) -> Result[Option[(Array[Option[String]], TextReader)], String]`：次のレコードのセルと、そのレコードの後に進んだリーダーを返す。終わりでは `None` を返す。
- 構文の誤りは `CSV record 3: unexpected end of input` のように、見出しを 1 番とするレコード番号を付ける。
- 値を返す形は `std.collections` の `RingBuffer.pop_front` の `Option[(T, Self)]` と同じである。リーダーは値なので閉じる操作はない。テキストは共有され、進むたびにコピーしない。
- 読み方は `Csv.records` と同じである。
  - 区切り、引用符、引用符の中の改行と CRLF、先頭の BOM（位置 0 だけ）を同じに扱う。
  - 途中の空行は空のセル 1 つのレコードとし、末尾の空行はレコードにしない（[ADR 0134](0134-std-unicode-numeric-and-format-fixes.md)）。
  - 1 レコードのセルは 65,536 個までである。
  - 保持するのは今のレコードのセルだけなので、テキスト全体の大きさに上限はない（`Csv.records` は 16 MiB）。
- 下位の操作 `Csv.record_at(text, at, opts) -> Result[Option[(Array[Option[String]], Int)], String]` を加える。
  - `at` から始まるレコードのセルと、その改行の後の位置を返す。
  - 位置は文字列のほかの操作と同じく Unicode のスカラー値で数える。範囲外（負、または長さより大きい）は `CSV position out of range` である。
  - 誤りにはレコード番号を付けない（`next_text` が付ける）。
- 位置を毎回先頭から数え直さないようにする。
  - インタープリター、ネイティブ、WASM は文字列が持つ直前の位置のキャッシュ（[ADR 0227](0227-shared-text-and-slices.md)）を使う。
  - JavaScript は直前の呼び出しが返した位置の UTF-16 のオフセットを覚える。
  - どちらも、レコードを順に読む全体の手間はテキストの長さに比例する。
- 型の検査、名前の解決、JavaScript の変換は `Csv.records` と同じ表に名前を加える。

### 検討した案

- 位置をバイト数（JavaScript では UTF-16 の単位）で持ち、外から見えない値にする案。リーダーを表示や比較するとターゲットごとに値が変わる。文字列の位置はどこでもスカラー値で数えるので、それに合わせた。
- 残りの文字列を返す案（`next(text) -> (cells, rest)`）。レコードごとに残りをコピーし、全体の手間がテキストの長さの 2 乗になる。
- ファイルと同じく、資源のハンドルにして `Async` の操作で読む案。文字列を読むだけなのに効果と閉じる操作が要る。値を返す形にした。
- 反復子を返す案。誤りを途中で返し、見出しとオプションを `Csv.decode_record` に渡すには、リーダーを値として持つほうが単純である。

## LangArena

CSV::Parse の Go の実装は `csv.NewReader(strings.NewReader(data)).ReadAll()` で全レコードを一度に読む。`bench/csv.shiki` は同じ処理をする `Csv.records` のまま変えない。

## 計測

`id,name,value` の 25 万行（6.5 MB、非 ASCII を含む）を読んで集計した。

| 実行先 | `next_text` の時間 | `Csv.records` の時間 | `next_text` の最大メモリ | `Csv.records` の最大メモリ |
| --- | --- | --- | --- | --- |
| インタープリター | 0.84 秒 | 0.59 秒 | 24 MB | 211 MB |
| ネイティブ | 0.40 秒 | 0.32 秒 | 12 MB | 197 MB |
| JavaScript | 0.63 秒 | 1.65 秒 | 158 MB | 399 MB |

17 MiB の文字列は、`Csv.records` では `input exceeds 16 MiB` になる。`next_text` では 17,408 レコードすべてを読める。

## 試験

- `crates/shiki-interpreter/tests/csv_stream.rs` の `text_records_*` は次のことを確かめる。
  - BOM、引用符の中の改行、途中と末尾の空行、引用符で囲んだ空のセルと BOM のセルを、`Csv.records` と同じセルで読む。見出しありとなしの両方で確かめる。
  - 非 ASCII の文字の位置、範囲外の位置、型付きの変換。
  - レコード番号付きの誤り、セル数の上限、オプションの誤り。
  - 16 MiB を超える文字列を読める。
- `tests/conformance/csv-text-stream.shiki` は同じ内容を、インタープリター、ネイティブ、WASM（`golden_output`、`differential_execution`）と JavaScript（`compare_execution_and_trap_spans`）で同じ出力になることを確かめる。
- `docs/src/content/docs/guide/data-exchange.md` の例は `guide` の試験で実行する。
