# 0076 — CSV の逐次読み込みとオプション付きの型付き変換

採用。CSV を 1 レコードずつ読み、構造体と往復できるようにする（#128）。[ADR 0016](0016-data-exchange.md) の `Csv.decode` / `Csv.encode` / `*_with` / `encode_sorted` の挙動と誤りの文言は変えない。新しい依存クレートは追加しない。

## API

- `std.csv.Options { delimiter, quote, decimal, header, bom, ignore_unknown }`（すべて `pub`）。`csv.options()` は RFC 4180 の既定（`,`、`"`、`.`、見出しあり、BOM なし、未知の列を拒否）、`csv.tsv()` は区切りをタブにしたもの。`with_delimiter` などの `impl` メソッドで 1 項目ずつ差し替える（ADR 0067 のオプション構造体）。
- 純粋な型付き変換（`T` は呼び出し側で推論し、`Array[Row]` の規則は ADR 0016 と同じ）：
  - `Csv.decode_options(text, opts) -> Result[Array[T], String]`
  - `Csv.encode_options(rows, opts) -> Result[String, String]`
  - `Csv.decode_record(header, cells, opts) -> Result[T, String]`。`header: Array[String]`、`cells: Array[Option[String]]` の 1 レコードを `T` に変換する。
  - `Csv.records(text, opts) -> Result[Array[Array[Option[String]]], String]`。見出しを含む全レコードを型なしのセルで返す。
- ファイルの逐次読み込み（`FileSystem` 効果、`read` 権限）：`Fs.csv(path, delimiter, quote) -> CsvRecords`、`Fs.next_record(stream) -> Option[Array[Option[String]]]`、`Fs.close_records(stream)`。`std.csv` の `open(path, opts)` は見出しを読んで検査した `Reader { header, options }` を返し、`next`、`close`、`read_all(path, opts, limit)`、`header_names(cells)` を提供する。
- 型 `std.csv.Options` は標準モジュールの普通の構造体なので、使うには `import std.csv` が要る。型検査器は `std::csv::Options` を名前で照合する。汎用関数の中から `Csv.decode_record` を呼ぶことはできない（開いた型引数は ADR 0016 どおり SHK-T011）。

## 方言

- 区切りは CR、LF、NUL、BOM 以外の 1 文字。引用符は ASCII の記号（`is_ascii_punctuation`）で、区切りとも小数点とも異なる。小数点は `.` か `,` で、区切りと異なる（`std.data.CsvOptions` と同じ規則と文言）。違反は `Err`。
- レコードは RFC 4180 に従う。区切りは LF または CRLF（混在可）、単独の CR は「expected LF after CR」。最後のレコードの改行は省略できる。空の入力は 0 件、空行は空のセル 1 つのレコード。引用符で囲んだセルの中では区切り・CR・LF をそのまま保持し、引用符 2 つで引用符 1 つを表す。引用符で囲まないセルの中の引用符、閉じ引用符の直後の区切り以外の文字、閉じていない引用符は `Err`。空白は保存する。
- 先頭の UTF-8 BOM（U+FEFF）は読み込み時に常に 1 つだけ取り除く。2 番目以降のレコードの BOM はデータとして残す。`bom: true` は書き出しの先頭に BOM を付ける。BOM で始まるセルは書き出し時に引用符で囲む。
- セルは `Option[String]` で表す。引用符のない空のセルは `None`、`""` は `Some("")`、それ以外は `Some(text)`。

## 列とフィールドの対応

- `header: true`：最初のレコードを見出しとし、各セルは空でなく互いに異なる。見出しのラベルは `@csv("…")` の別名を含めてフィールドに対応させる。JSON の `Json.decode` と同じく、見出しにない `Option` フィールドは全行 `None`、見出しにない必須フィールドは `missing CSV column "label"`。対応するフィールドのない列は `unknown CSV header "label"` で拒否し、`ignore_unknown: true` のときは読み飛ばす。
- `header: false`：セルを宣言順（ホストレコードは辞書順）のフィールドに対応させる。セル数がフィールド数と異なれば `Err`。`ignore_unknown: true` のときは末尾の余分なセルだけを読み飛ばす。
- どのレコードも見出しと同じセル数を持つ。違えば `CSV record N: expected W columns, found K`。
- 値の解釈は ADR 0016 と同じ。`Int` は符号付き 64 ビットで範囲外は `Err`、`F64` は有限値だけで `NaN`、`inf`、`1e400` は `Err`、`Bool` は `true` / `false`、`Char` は 1 文字。`Option[T]` は引用符のない空セルだけを `None` にする。`Option[String]` の `""` は `Some("")`。`Option[Int]` などの `""` は存在する空の値として解釈し、数値でないため `Err` になる。小数点が `,` のときは `F64` のセルだけを変換し、`.` を含む値は拒否する。
- 書き出しは宣言順、CRLF。`None` は引用符のない空セル、空文字列は引用符 2 つ。区切り・引用符・CR・LF を含むセルと BOM で始まるセルを引用符で囲む。`F64` の `NaN` と無限大は `Err`。`header: false` では見出し行を書かない。`decode_options` と `encode_options` を同じオプションで使うと値が往復する。

## 誤りの位置

レコード番号は 1 から数える。見出しがあれば見出しが 1 番、最初のデータが 2 番（ADR 0016 と同じ）。純粋な変換は `CSV record N, label: …`、`Csv.records` と `Fs.next_record` は `CSV record N: …`、`Csv.decode_record` は `CSV column label: …` を返す。

## 資源上限

- 純粋な変換：入力と出力は 4 MiB、セルは 262,144 個まで（ADR 0016）。1 レコードは 65,536 セルまで。
- ストリーム：1 レコードの改行を除くバイト数は `file_limit`（既定 4 MiB、`Fs.lines` の 1 行と同じ）まで。引用符の中の改行を含めて数え、上限を超えた時点で読み込みをやめる。1 レコードは 65,536 セルまで。ファイル全体の長さには上限がない。UTF-8 以外の符号化は扱わない（不正な列は `CSV record N: invalid UTF-8`）。
- レコードの境界は ASCII の引用符のバイトを数えて決める。UTF-8 の多バイト文字は ASCII のバイトを含まないため、引用符の対応は文字単位の解析と一致する。各レコードは純粋な `Csv.records` と同じ解析器で読むため、同じファイルの内容に対して同じセルと同じ誤りを返す。
- `Fs.lines` と同じく、別名は同じ読み取り位置を共有し、EOF、`Fs.close_records`、最初の誤りでファイルを閉じる。閉じた後の読み取りは `file stream closed`。`CsvRecords` は `Send` であり、同時に使えば `file stream busy`。

## ターゲット

純粋な変換はインタプリタ・ネイティブ AOT・WASM AOT で同じ実装（`crates/shiki-interpreter/src/codec.rs`）を使い、`tests/conformance/csv.shiki` で出力の一致を確かめる。`Fs.csv` 系は `Fs.lines` と同じくインタプリタで実行し、ネイティブと WASM のビルドでは SHK-B001 として拒否する。JavaScript ターゲットは CSV 変換に対応しない（従来どおり SHK-B001）。

## 検証

`tests/conformance/csv.shiki` は RFC 4180 の各規則（引用したカンマ、二重の引用符、CRLF と LF、引用符内の改行、末尾の改行の有無、空のセル、BOM、閉じていない引用符と不正な位置の引用符）、オプションの検査、型付き変換の誤りと往復を扱う。`crates/shiki-interpreter/tests/csv_stream.rs` はストリームと純粋な解析の一致、別名と終了、上限、権限、効果の検査を確かめる。
