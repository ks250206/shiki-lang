# ADR 0172 — JavaScript でタスクの取り消し、`Json`・`Csv` の型付き変換、チャネルを動かす

採用。対象は JavaScript の出力（`crates/shiki-cli/src/backend/javascript`）。言語の意味、構文、予約語、演算子、prelude の名前、ほかのターゲットは変えない。Issue #221、#222 に対応する。

```shiki
struct Row { name: String, value: Option[Int] }

async fn produce(out: Channel[Int]) -> Result[Unit, String] effects { Async } {
  for i in 0..<3 {
    (await Channel.send(out, i))?
  }
  await Channel.close(out)
}

async fn total(input: Channel[Int]) -> Result[Int, String] effects { Async } {
  let mut sum = 0
  while true {
    match (await Channel.recv(input))? {
      Some(v) => { sum = sum + v },
      None => break,
    }
  }
  Ok(sum)
}

fn rows(text: String) -> Result[Array[Row], String] { Csv.decode(text) }

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let numbers = (await Channel.new[Int](1))?
  println(await Task.zip(produce(numbers), total(numbers)))
  println(Json.encode(rows("name,value\na,1\nb,\n")?))
  Ok(())
}
```

```text title="実行結果"
(Ok(()), Ok(3))
Ok("[{\"name\":\"a\",\"value\":1},{\"name\":\"b\",\"value\":null}]")
```

## 背景

JavaScript の出力は `Task.join`・`Task.zip`・`Task.all` をイベントループで動かしていたが、`Task.timeout`、`Task.select`、失敗したタスクのほかのタスクの中断、`Json`・`Csv` の型付きの変換、チャネルは、ビルド時に呼び出し位置の `SHK-B001` になっていた。インタプリタはこれらを Rust で実装している（`eval/tasks.rs`・`host.rs` の取り消し、`codec.rs` の変換、`host/sync.rs` のチャネル）。

## 決定

### タスクの取り消し

- 実行文脈に取り消しの範囲（`scope`）の鎖を持たせる。`Task.timeout` は期限 `{ parent, end }`、タスク群（`Task.join`・`Task.zip`・`Task.select`・`Task.all` の組）は `{ parent, end, waiters }` で、失敗したタスクか `Task.select` の最初に終わったタスクが `end` を決めて待っているタスクを起こす。`defer` の後始末は `{ parent, grace: true }` で、外側の範囲に 250 ms の猶予を与える（インタプリタの `begin_cleanup` と同じ）。
- 範囲の中のタスクは、関数の入口とループの繰り返しで 64 回に 1 回時計を読み、`await` の後はすぐに確かめ、取り消されていれば `SHK-R009: task cancelled` で止まる。非同期関数のループは 256 回に 1 回イベントループに処理を譲り、ほかのタスクの時計とタイマーを進める。範囲の外のコードは時計を読まない。
- `Task.sleep`・`Http.get`・チャネルの待ちは範囲の取り消しで `Err("timeout or cancellation")` になる。`Http.get` は取り消しの時点で `fetch` を中断し（`AbortSignal`）、ポリシーの `timeout_ms` まで待たない（インタプリタの `interrupt` と同じ）。`Task.timeout` は自分の期限だけを `Err("timeout")` にする。タスク群の失敗は、取り消しを観測しただけのタスク（`SHK-R009`）より原因のタスクの診断を優先し、`Task.select` で負けたタスクの `SHK-R009` は失敗としない。
- `Task.select` の値は `(添字, 値)` で、タスクの引数は組を始める前にすべて評価する（[ADR 0170](0170-task-all-worker-closures.md)）。

### `Json` と `Csv`

- 型検査器が呼び出しごとに決めたデータの形（`Shape`）を、`Shape::javascript` で JavaScript のリテラルにする。改名・既定値・省略・`flatten`・列挙型の表し方・物理量の単位・独自の変換関数は、形の中で解決済みのキーと値として渡す。リテラルは呼び出しごとのモジュール変数に初回だけ作る。
- `codec.mjs` は `codec.rs` と同じ規則で書き出しと読み込みを行う。JSON の誤りの位置は UTF-8 のバイト数で数え、`JSON byte N: …` の文言、4 MiB の入出力、262,144 個の値、無視する値の入れ子 64 段の上限、浮動小数点数の表記（Rust の `{:?}`）、未知のキーの表記（Rust の文字列の `{:?}`）を合わせる。物理量の単位の文字列は `parse_unit_str` と同じ文法と文言で読む。
- CSV は RFC 4180 の読み書き、見出しと列の対応、10 進コンマ、区切りと引用符の検査、`std.csv` のオプション（`Csv.decode_options`・`Csv.encode_options`・`Csv.decode_record`・`Csv.records`）と `Csv.columns`（`std.data`）に対応する。末尾の空行の扱い（[ADR 0134](0134-std-unicode-numeric-and-format-fixes.md)）も同じである。
- `Toml` と `Yaml` は Rust の `toml` と `serde_yaml` の構文解析と書き出しに結果と文言が依存するため、この ADR では対象にせず、引き続き `SHK-B001` とする。

### チャネル

- `Channel.new`・`send`・`recv`・`select`・`close` を `sync.mjs` で実装する。容量 0〜1024（0 は[ランデブー](0181-aot-channels.md#容量-0-のランデブー)）、1 通と 1 本の待ち行列あたり 64 KiB の上限（`storage.rs` と同じ数え方で、`Char` は型から区別する）、閉じたチャネルへの送信、1〜32 本の `select`、チャネルを運ぶ値の循環と深さ 512 の上限の文言を合わせる。
- 誰も持たなくなったチャネルの関係は、ホストの回収の後に外す（[ADR 0175](0175-javascript-dropped-channels.md)）。
- 待ちの上限は `Task.sleep` と同じ `max(10000, timeout_ms)` ミリ秒である。
- 行き詰まりの報告（[ADR 0136](0136-wait-limits-and-deadlock-detection.md)）のため、インタプリタと同じ数え方でタスクを数える。組の最初のタスクは親が、ほかのタスクはワーカーが動かし、自分のタスクを終えて組を待つ親と `Task.timeout` の外でチャネルを待つタスクが、ワーカーの数より多い状態が変化なく 200 ms 続くと、待っているタスクの操作が `Err("deadlock: every task is waiting on a channel or lock")` で終わる。
- `Mutex`・`Semaphore`・`Atomic` はこの ADR の対象外である（[ADR 0176](0176-javascript-locks-and-atomics.md) で実装した）。

## 結果

- `Task.timeout`、`Task.select`、`Json`・`Csv`、チャネル、`std.serde`、`std.data` の CSV 読み込みを使うプログラムが JavaScript でインタプリタと同じ出力になる。
- 1 MB の JSON 文書と 1.5 MB の CSV の書き出しと読み込みは、デバッグビルドの CLI で 1 秒前後で、インタプリタと同程度である。
- 範囲の中のタスクは時計を読む分だけ遅くなる。範囲の外のコードは変わらない。

## 試験

- `tests/conformance/task-cancellation.shiki`・`json-serde.shiki`・`csv-serde.shiki`: 4 ターゲットで照合する。`json-codec`・`codecs`・`csv` とともに `crates/shiki-cli/tests/javascript.rs` の照合の一覧に加える。
- `crates/shiki-cli/tests/fixtures/channels.shiki`: チャネルはネイティブと WASI にないため、インタプリタと JavaScript だけで照合する。
- `crates/shiki-cli/tests/javascript.rs` の照合: `Task.timeout` の中の `Task.select` と失敗、`examples/portable_async`・`exchange`・`dataframe`・`instrument-csv`・`current-ramp`・`concurrency`・`typed-channels`。
