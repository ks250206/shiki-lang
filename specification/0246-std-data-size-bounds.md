# ADR 0246 — `std.data` の大きさを入力で抑える

採用。対象は `std.data`（[ADR 0044](0044-data-science.md)、[ADR 0144](0144-std-module-limits-time-url-yaml.md)）と、`data.read_csv` が使う `Csv.columns`（[ADR 0221](0221-larger-standard-library-limits.md)）。構文、予約語、型、関数の名前と引数は変えない。インタープリター、ネイティブ、Wasm は同じ `data.shiki` と Rust の読み取りを使い、JavaScript は `codec.mjs` に同じ規則を実装する。

```shiki
import std.data as d

fn main() -> Result[Unit, String] effects { Console } {
  let n = 600000
  let ids = (0..<n).map(fn(i: Int) { "id" + (i % 100).to_string() }).collect()
  let df = d.frame([d.Strings(d.series("id", ids)), d.Ints(d.series("v", Array.filled(n, 1)))])?
  println(df.group_by("id")?.sum("v")?.int_values("v")?[0])
  let dim = d.frame([
    d.Strings(d.series("id", (0..<100).map(fn(i: Int) { "id" + i.to_string() }).collect())),
    d.Floats(d.series("w", Array.filled(100, 0.5))),
  ])?
  println(df.inner_join(dim, "id")?.rows)
  let pairs = d.frame([d.Ints(d.series("k", Array.filled(1100, 7)))])?
  println(pairs.inner_join(pairs, "k").map(fn(j: d.DataFrame) { j.rows }))
  Ok(())
}
```

```text title="実行結果"
6000
600000
Err("join exceeds 1048576 rows")
```

## 背景

H2O.ai の db-benchmark（集計と結合）の一部を `std.data` に移したプログラムは、100,000 行 × 5 列（500,000 セル）より大きくできなかった。表、結合の結果、集計の結果はどれも 1,048,576 セルまでで（ADR 0144）、ADR 0221 もこの上限を変えなかった。db-benchmark の最も小さい大きさは 10,000,000 行で、1,000,000 行でも 100 個のキーの次元表と結合した結果は 6,000,000 セルになる。

ADR 0221 は、1 回の呼び出しが確保するメモリを入力の大きさの定数倍に抑えることを上限の目的とした。`std.data` の固定のセル数はこの目的より厳しい。表を作る配列はすでにあり、選択・並べ替え・集計の結果は入力より大きくならない。入力の大きさに比例しない確保ができるのは、結果がキーの重複の積になる結合だけである。

## 決定

### 上限

| 対象 | 従来 | 本決定 |
| --- | ---: | ---: |
| `frame`・`from_json`・`with_column`、`select`・`filter`・`head`・`sort_by`・`drop`・`rename` の結果 | 1,048,576 セル | 固定の上限なし |
| `group_by` のグループ、`sum` などの集計と `agg` の結果 | 1,048,576 セル | 固定の上限なし |
| `inner_join`・`left_join` の結果 | 1,048,576 セル | `left.rows + right.rows` 行と ⌊1,048,576 / 列数⌋ 行の多いほう |
| `read_csv` などのセル（`Csv.columns`） | 1,048,576 セル | 入力の 1 バイトに 1 セル（入力は 16 MiB まで） |

- 結合の行数は、従来どおり結果を作る前にキーの一致を数えて確かめる。超えると `Err("join exceeds 16384 rows")` のように上限の行数を返す。
- どのキーも左右の少なくとも一方では 1 回までなら、結果は `left.rows + right.rows` 行以下である。キーがどちらかで一意な結合（事実表と次元表の結合など）は、大きさによらず成功する。
- ⌊1,048,576 / 列数⌋ 行の項は、従来成功した結合（多対多を含む）を引き続き成功させるために残す。
- CSV のセルは、入力の最後のものを除いて区切りか改行の前にあるので、入力の 1 バイトに 1 セルを超えない。`Csv.columns` が値を数える予算（`too many values`）はこの数にし、表のセル数の上限は置かない。JavaScript は UTF-16 の単位で数える。UTF-16 の単位の数は UTF-8 のバイト数以下で、どちらの予算も尽きないので、同じ入力は同じ結果になる。
- 集計で数を数える配列は、`Array.filled` の 2^24 要素（ADR 0221）を超えるグループの数では `push` で伸ばす。グループの数に上限を作らない。
- 列は従来どおり 64 個までである。

### 結合で左の列を写さない

すべての左の行がちょうど 1 行の結果になったとき（右のキーが一意で、内部結合ではすべての左の行が一致したとき）、左の列を写さずにそのまま結果の列にする。結果の値は従来と同じである。db-benchmark の J1（内部結合）と J2（左結合）はこの場合に当たり、結果のために新しく作る列は右の列だけになる。

### 変えないもの

- 列の数（64）、列名の大きさ（256 バイト）、`to_csv` の出力（4 MiB）。
- `Csv.records`・`Csv.decode` などの 1,048,576 個のセル、JSON・CSV の入力の 16 MiB（ADR 0221）。`read_csv` の入力も 16 MiB までである。
- `Series[T]` の表現（`values: Array[Option[T]]`）。

### 安全である理由

ADR 0221 と同じく、1 回の呼び出しが確保するメモリは入力の大きさの定数倍か、固定の大きさに収まる。

- 表を作る関数は渡された配列を共有し、各列を 1 回確かめる。新しく確保するのはスキーマ（64 列まで）だけである。
- 選択・並べ替え・集計の結果の行数は入力の行数以下で、列は 64 個以下である。結果のセルは入力の行数の 64 倍以下になる。
- 結合の結果は `max(left.rows + right.rows, ⌊1,048,576 / 列数⌋)` 行で、セルは入力の行数の和の 64 倍か 1,048,576 個以下である。
- CSV のセルは入力のバイト数 + 1 個以下で、入力は 16 MiB までである。

## 計測

db-benchmark の一部（Q1〜Q4 の集計、J1 の内部結合、J2 の左結合、F1 の絞り込みと集計。5 列の表）を、行数を変えて 1 回ずつ実行した。時間は実行全体で、ネイティブはビルドを含まない。メモリは最大の常駐量である。4 コアの Linux で計った。

| 行数 | インタープリター | ネイティブ |
| ---: | ---: | ---: |
| 100,000 | 4.3 秒、129 MiB | 0.9 秒、110 MiB |
| 1,000,000 | 44.8 秒、1,079 MiB | 9.6 秒、1,060 MiB |
| 10,000,000 | 467.1 秒、10,465 MiB | 120.3 秒、10,447 MiB |

- 左の列を写さない変更の前は、1,000,000 行のネイティブが 10.4 秒・1,191 MiB で、J1 は 1.24 秒（変更後 0.87 秒）だった。10,000,000 行のネイティブは、仮想メモリを 13 GiB に制限すると、変更前は J1、変更後は F1 で確保に失敗した。表の 10,000,000 行は 16 GiB に制限して計った（実メモリは 16 GB）。
- メモリの大半は `Array[Option[T]]` の値である。インタープリターとネイティブの実行時では、配列の要素は 48 バイトの値で、`Some(x)` ごとに別の領域（64 バイト）を確保する。10,000,000 行 × 5 列の表は、それだけで約 5.6 GB になる。
- 高カーディナリティの集計（Q3）はグループの数も行数に比例して増え（1,000,000 行で 10,000、10,000,000 行で 100,000）、行数より速く伸びる。

## 検討した代案

- 固定のセル数を大きくする（2^24 など）。表の大きさはすでに入力で決まっていて、どこに置いた上限もそれより大きな表を拒む理由にならない。
- 結合の結果を入力の行数の和だけで抑える。従来成功していた小さな多対多の結合（300 行どうしで 90,000 行など）が失敗するので、1,048,576 セルの項を残した。
- 結合の上限を引数で受け取る関数を加える。必要になるのは大きな多対多の結合だけで、まだ使い道がない。
- 必須の列を `Array[T]`、欠損のある列を `Array[T]` と有効ビットで持つ。`Int`・`F64`・`Bool` の列は詰めた配列（1 要素 8 バイト）になり、メモリは数分の 1 になる。しかし `Series.values` は公開のフィールドで、利用者のコード、`to_json` の JSON の形、`std.parquet` などの変換がこの型に依る。互換性を壊すので、本決定では行わない。実行時の配列に `Option` の詰めた表現を加える方法は、`data.shiki` ではなく実行時の変更になる。

## 互換性

これまで上限で `Err` になった大きさの表、集計、CSV が成功する。結合は従来成功したものがすべて成功し、上限を超えたときの文言は `join exceeds 1048576 cells` から `join exceeds N rows`（N は上限の行数）に変わる。`table exceeds 1048576 cells` と `aggregate exceeds 1048576 cells` はなくなる。

次の記述は、この決定で置き換える。

- ADR 0044 の「全体のセル数を 65,536 以下とする」。
- ADR 0144 の「上限」の表の「`std.data` の表・結合・集計、`data.read_csv`」の行と、「表を読む `Csv.columns` は、汎用の 262,144 値の予算ではなく表のセル数の上限で入力を数える」。
- ADR 0221 の「変えないもの」の「`std.data` の表（1,048,576 セル）」。

## 試験

- `crates/shiki-interpreter/tests/data_science.rs` の `data_sizes_follow_the_input`：64 列 × 16,385 行（1,048,640 セル）の表、その 63 個の集計、左の列をそのまま使う内部結合と左結合、多対多の結合の `join exceeds 16384 rows`。
- 同じファイルの `inner_join_preserves_match_order_and_omits_null_keys` は、1,025 行どうしの結合が `join exceeds 1048576 rows` になることを確かめる。集計の上限の試験は取り除いた。
- `crates/shiki-interpreter/tests/stdlib_limits.rs` の `csv_columns_follow_the_input_size`：1,572,864 セルの `Csv.columns` と、すべてのセルが空の CSV。`crates/shiki-cli/tests/javascript.rs` の `standard_limits_match_the_interpreter` に同じ入力を加え、JavaScript と比べる。
