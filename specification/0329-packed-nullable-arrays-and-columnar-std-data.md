# ADR 0329 — `std.data` の列を詰めて持ち、重い処理をホストで行う

採用。対象は `std.data`（[ADR 0044](0044-data-science.md)、[ADR 0246](0246-std-data-size-bounds.md)）と、インタープリターの配列の表現（`crates/shiki-interpreter/src/array.rs`）。構文、予約語、型、公開する関数・型・フィールドの名前と引数は変えない。`Series[T]` は従来どおり `values: Array[Option[T]]` を持つ。Issue #436。

```shiki
import std.data as d

fn main() -> Result[Unit, String] effects { Console } {
  let n = 1000000
  let ids = Array.from_fn(n, fn(i: Int) { "id" + (i % 100).to_string() })
  let df = d.frame([d.Strings(d.series("id", ids)), d.Ints(d.series("v", Array.filled(n, 1)))])?
  let totals = df.group_by("id")?.sum("v")?
  println(totals.rows.to_string() + " " + totals.int_values("v")?[0].to_string())
  println(df.filter(Array.from_fn(n, fn(i: Int) { i % 2 == 0 }))?.rows)
  Ok(())
}
```

```text title="実行結果"
100 10000
500000
```

## 背景

ADR 0246 で `std.data` の表の大きさの上限を外した後も、H2O.ai の db-benchmark の一部（5 列の表で Q1〜Q4 の集計、J1 の内部結合、J2 の左結合、F1 の絞り込みと集計）は 10,000,000 行でネイティブが約 10.4 GB と約 120 秒、インタープリターが約 8 分かかった（ADR 0246 の計測）。原因は二つある。

- メモリ。インタープリターと、それを埋め込むネイティブと WASI のプログラムでは、配列の要素は 48 バイトの値で、`Some(x)` ごとに別の領域を確保する。`Series[T].values` は `Array[Option[T]]` なので、`Int`・`F64` の列でも 1 セル 100 バイト以上になる。
- 時間。`series` の `Some` への包み直し、`frame` の欠損と有限性の確認、`group_by` の振り分け、集計、結合の索引、`filter` と結合の行の取り出しは、どれも `data.shiki` の 1 セルごとのループで、評価器が 1 ステップずつ実行していた。

## 決定

二つを組み合わせる。どちらも `data.shiki` の公開の形を変えず、インタープリター・ネイティブ・WASI（同じ評価器を使う）の三つが同時に速くなる。JavaScript は従来どおり `data.shiki` を翻訳して実行する。

### 1. `Array[Option[T]]` を詰めて持つ

実行時の配列（`array::Buffer`）に三つ目の表現 `Buffer::Nullable` を加える。

- 中身は、各要素の値を並べた配列（`inner`）と有効ビット（`valid`）である。`inner` は既存の表現をそのまま使う。`Int`・`F64`・`Bool`・`Char` は 1 要素 8 バイトの詰めた配列、`String` などは値の配列になる。欠損の要素は、`inner` に読まれない埋め草（0 か `()`）を置く。
- `valid` はビット `i` が要素 `i` の有無を表す。欠損がない列では `None` で、有効ビットの領域も持たない。欠損がある列でも 1 要素 1 ビットである。
- `series(name, values)` は `values` の領域をそのまま `inner` にし、`valid` を `None` にする。要素を写さず、O(1) である。`to_values` も、欠損がなければ `inner` をそのまま返す。
- この表現を作るのは次節の `std.data` のカーネルだけである。`Buffer::from(Vec<Value>)` などほかの経路は従来どおり詰めた配列か値の配列を作る。
- 他のすべての配列の操作は、この表現を `Some(x)` と `None` の配列として扱う。要素の読み出し・長さ・反復・等値・表示は要素ごとに `Some(x)` を作って答え、`xs[i] = v` と `push` は、値が `inner` に入る限り詰めたまま書き、入らなければ（別の種類の数など）一度だけ値の配列に戻してから書く。並べ替え・挿入・削除などは値の配列に戻してから行う。`&[Value]` を要求する汎用の経路には、詰めた配列と同じく、初めて要求されたときに値の列を作って持つ。数値ループのコンパイル（`eval/numeric.rs`）は、この表現の配列も値の配列と同じ型として受け付け、要素ごとに読み書きする。

### 2. 重いループをホストのカーネルにする

`data.shiki` の重いループを、非公開の関数（カーネル）に切り出す。

| カーネル | 使う操作 |
| --- | --- |
| `all_present` | `series` |
| `any_missing`・`all_finite` | `frame`（`field`） |
| `missing_count`・`present_values` | `Series.null_count`・`Series.to_values`（`int_values` など） |
| `take_values`・`outer_take_values` | `select` 以外の行の取り出し（`filter`・`head`・`sort_by`・結合） |
| `mask_indices`・`first_indices`・`split_missing` | `filter`・`head`・`sort_by` |
| `string_groups`・`int_groups` | `group_by` |
| `bucket_counts`・`present_counts`・`int_totals`・`int_means`・`float_totals` | `sum`・`count`・`min`・`max`・`mean`・`agg`・`count_rows` |
| `string_join_index`・`int_join_index` | `inner_join`・`left_join` |

- カーネルの Shiki の本体が結果を定める。本体は切り出す前のループと同じ手順で、JavaScript はこれを実行する。
- 評価器は、`std::data::` のカーネルの呼び出しを `crates/shiki-interpreter/src/columnar.rs` の同じ手順の Rust の実装で置き換える。列を一度だけなめ、セルごとの値を作らない。結果の列は前節の表現で返す。数値ループのコンパイルはカーネルをインライン化しない。
- カーネルが知らない表現の引数（値の配列の中の追跡中の浮動小数点数など）や範囲外の添字に出会ったときは、Rust の実装は何もせずに Shiki の本体に任せる。範囲外の添字の `SHK-R007` などの診断は本体が出すので、従来と同じになる。
- コンパイル時の評価（燃料を数える評価）では、本体の手順を数えるためにカーネルを使わない。

### 同じ結果になること

Rust の実装は Shiki の本体と同じ順序で同じ演算をする。

- グループは最初に現れた順、結合の行は左の行の順に右の行の順で、欠損のキーはグループにも一致にも加えない。
- `Int` の合計は `checked_add` で、あふれると `Err("integer sum overflow")` を返す。`F64` の合計は行の順に `0.0` から足し、平均は従来の更新式（符号が異なる値は古い平均を先に縮める）で同じ順に計算する。最小・最大の比較も同じ式である。
- 結合は結果を作る前に一致を数え、ADR 0246 の上限 `max(left.rows + right.rows, ⌊1,048,576 / 列数⌋)` を超えると同じ `Err("join exceeds N rows")` を返す。すべての左の行がちょうど 1 行になったとき左の列を写さないこと（ADR 0246）も変えない。
- 列名・列数・型・欠損・有限性の検査とその順序も変えない。`join` の `join key type mismatch` は、従来どおり列数と重複の検査より先に確かめる。

### 変えないもの

- `Series[T]`・`Column`・`DataFrame`・`Groups` の形と公開の関数、`to_json` の JSON の形、`to_csv`・`read_csv`・`std.parquet` の変換。
- ADR 0246 の上限と文言。
- JavaScript の生成するコードの意味（カーネルの本体は切り出す前のループと同じである）。

## 計測

db-benchmark の一部（ADR 0246 と同じ 5 列：`id1`・`id2` は 100 種類、`id3` は行数 / 100 種類の文字列、`v1` は `Int`、`v2` は `F64`。Q1 は `id1` ごとの `v1` の合計、Q2 は `id2` ごとの `v1` の合計と `v2` の平均、Q3 は `id3` ごとの同じ集計、Q4 は `Int` の `v1` ごとの `v2` の最小・最大・個数、J1 は 100 行の次元表との内部結合、J2 は 90 行の次元表との左結合、F1 は `v1 > 2` の絞り込みと `id1` ごとの `v2` の合計）を、行数を変えて 1 回ずつ実行した。時間は実行全体（表の生成を含み、ネイティブはビルドを含まない）、メモリは最大の常駐量（`/usr/bin/time` の Maximum resident set size）である。ネイティブは `shiki build --target native` で作ったプログラムである。12 コア・46 GB の Linux（x86_64）で計った。変更前は `5cb3745` で、すべての行数で出力は変更前と一致した。

| 行数 | インタープリター（変更前） | インタープリター（変更後） | ネイティブ（変更前） | ネイティブ（変更後） |
| ---: | ---: | ---: | ---: | ---: |
| 100,000 | 2.40 秒、104 MiB | 0.18 秒、50 MiB | 2.42 秒、104 MiB | 0.17 秒、52 MiB |
| 1,000,000 | 24.30 秒、811 MiB | 1.60 秒、274 MiB | 23.92 秒、811 MiB | 1.59 秒、276 MiB |
| 10,000,000 | （計らず） | 16.21 秒、2,516 MiB | 258.60 秒、7,670 MiB | 16.04 秒、2,518 MiB |

- Issue #436 の目標（10,000,000 行のネイティブが 4 GB 以下、1,000,000 行のインタープリターが変更前の半分以下）を満たす。ADR 0246 の 4 コアの計測（1,000,000 行のインタープリターが 44.8 秒、10,000,000 行のネイティブが 10,447 MiB）と比べても同じである。
- 残る時間の大半は表の生成（利用者のクロージャーを行ごとに呼ぶ `Array.from_fn`）で、残るメモリの大半は文字列の列である。文字列の列は値の配列（1 要素 48 バイト）のままで、`series` はそれを写さずに共有し、絞り込みや結合で取り出した文字列も値の配列になる。
- WASI のプログラム（`shiki build --target wasm` を Wasmtime 51 で実行）の 100,000 行は 1.58 秒（Wasmtime のコンパイルを含む）で、出力は他のターゲットと一致した。

## 検討した代替案

- `Series` を `Array[T]` と有効ビットの組に変える。公開のフィールド `values` の型が変わり、利用者のコード、`to_json` の JSON の形、`std.parquet` などの変換を壊す（ADR 0246 でも退けた）。
- `Buffer::from` で `Option` の配列をいつも詰める。利用者のすべての `Array[Option[T]]` の表現が変わり、数値ループのコンパイルが扱う形も変わる。利点は `std.data` に限られるので、カーネルが作る列だけを詰める。
- 文字列の列を辞書（重複のない文字列と 4 バイトの符号）で持つ。10,000,000 行で残るメモリをさらに減らせるが、目標は満たしており、文字列の配列の表現を変える範囲が広いので、本決定では行わない。
- `data.shiki` の公開の関数そのものを Rust で置き換える。結果を作る記録型の組み立て、エラーの順序、スキーマの検査まで二重に持つことになる。カーネルは配列と数だけを受け渡すので、Shiki の本体と Rust の実装を一対一で比べられる。

## 互換性

結果、エラー、出力は変わらない。`Series.values` から得た配列は、詰めた表現でも従来と同じ `Array[Option[T]]` として振る舞う。インタープリター・ネイティブ・WASI では `std.data` の重い操作が速くなり、メモリが減る。JavaScript の動作は変わらない。

## 試験

- `crates/shiki-interpreter/src/array.rs` の `nullable_buffers_read_write_and_grow_like_boxed_options` と `validity_allocates_only_for_a_missing_slot`：70 要素（有効ビット 2 語）の詰めた列が値の配列と同じ読み書き・追加・切り詰め・連結・並べ替えになること、別の種類の値で値の配列に戻ること、共有された列が書き込みで変わらないこと。
- `crates/shiki-interpreter/tests/data_science.rs` の `columnar_series_values_behave_as_arrays_of_options`：カーネルが作った列の添字・反復・数値ループ・`map`・`reverse`・`slice`・`contains`・代入・`push`・`concat`・表示・パターン照合。
- `crates/shiki-cli/tests/data_science.rs` の `columnar_kernels_match_the_shiki_bodies_on_every_target`：`fixtures/data-columnar.shiki`（欠損のある列とない列のすべての型、`String`・`Int` のキーの `group_by` と `sum`・`mean`・`count`・`min`・`max`・`agg`・`count_rows`、欠損のキー・重複キー・一致しない行のある内部結合と左結合、`join exceeds N rows`、`filter`・`head`・`sort_by`・`select`・`drop`・`rename`、`to_json`・`from_json`・`read_csv`・`to_csv`、整数のあふれ、非有限値と欠損の検査、64 を超えるグループと有効ビットの語の境界）の出力を、変更前の純粋な Shiki の実装の出力（`fixtures/data-columnar.out`）と比べる。インタープリター、`--target native`・`wasm`・`js` の実行、`shiki build --target native` のプログラム、WASI のランナーと Wasmtime があるときは `shiki build --target wasm` のプログラムを比べる。
