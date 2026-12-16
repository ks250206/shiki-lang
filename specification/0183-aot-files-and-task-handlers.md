# ADR 0183 — ネイティブ AOT のファイルアクセスと、タスクを囲むハンドラー

採用。対象はネイティブ AOT と WASM AOT の完全なランタイム（`compiled.rs.in`・`files.rs.in`）、AOT の lowering、`shiki run --target native` の `--policy`。言語の意味、構文、予約語、演算子、prelude の名前は変えない。Issue #221 の「native と wasm で使えない：Fs」と、[ADR 0154](0154-user-effects-on-every-backend.md) が残した「タスクを囲むハンドラーとホスト操作の差し替え」に対応する。

```shiki
effect Rate() -> Int

async fn quote() -> Result[Int, String] effects { Async, Rate, Clock } {
  let day = (await Clock.now_millis())?
  Ok(day * Rate())
}

fn now() -> Result[Int, String] { Ok(4) }
fn nanos() -> Result[Int, String] { Ok(0) }
fn sleep(ms: Int) -> Result[Unit, String] { Ok(()) }

fn get(address: String, path: String) -> Result[String, String] {
  if path == "/menu" { Ok("tea") } else { Err("not found") }
}

async fn main() effects { Async, Console } {
  println(await Rate.handle(Clock.handle(Task.join(quote(), quote()), now, nanos, sleep), fn() { 25 }))
  println(await Http.handle(Http.get("127.0.0.1:80", "/menu"), get))
}
```

```text title="実行結果（interpreter・native・wasm）"
[Ok(100), Ok(100)]
Ok("tea")
```

## 背景

- `Fs.read_text` などのファイル操作は、`--target native` と `--target wasm` では呼び出し位置の `SHK-B001` でビルドが止まった。AOT のプログラムにはポリシーがなく、ファイルの権限を渡す方法がなかった。
- タスクを囲む `await Op.handle(task, handler)` と、`Clock.handle`・`Random.handle`・`Http.handle`・`Http.handle_request`・`Fs.handle_read`・`Fs.handle_read_bytes` は、ADR 0154 でインタープリターだけに残し、ほかのターゲットでは `SHK-B001: task handlers require the native interpreter` などになっていた。

## 決定

### ネイティブのファイル操作

ネイティブのプログラムは、インタープリターのファイル操作のコード（`host/files.rs`、cap-std）をそのまま取り込む。パスの検査、シンボリックリンクで外へ出る経路の拒否、エラーの文言（`file not found: x.txt`、`expected a relative path inside the granted directory`、`cannot modify the granted root` など）、行と CSV のストリーム、`replace_text` の置き換え、一時ファイルと終了時の削除は、インタープリターと同じコードで動く。

- 対象は `Fs` のすべての操作。`Fs.open_reader`・`Fs.create_writer`・`Fs.append_writer` が返す `Io` のストリームも、インタープリターの `host/io.rs` のストリームの型と、それに対する `Io.read`・`Io.read_line`・`Io.read_until`・`Io.write`・`Io.flush`・`Io.close`（`file_stream`）をそのまま取り込む。バッファーの大きさ、`file_limit` による書き込みの上限（`file would exceed … bytes`）、行の上限、別名が 1 つの位置を共有すること、読み込みの失敗でストリームが閉じること、閉じた後の `stream closed`、最後の別名が消えたときの書き出しはインタープリターと同じである。ネイティブのプログラムにはほかのストリーム（`Io.buffer`・`Io.stdin` など、TCP）がないので、`Io` の操作はファイルのストリームだけを扱う。それらの作成は従来どおり `SHK-B001` である。
  - 当初はストリームを対象外としていたが、Issue #221 の続きで加えた。インタープリターの `io_op` からファイルのストリームの部分を `file_stream` として切り出し、両方が同じコードを使う。
- 権限は実行時に渡す。`shiki run --target native --policy FILE` と、ビルドした実行ファイルの `program --policy FILE --` が同じ書式を読む。ルートはポリシーのファイルからの相対パスである。
- ネイティブが読むキーは `files`・`read_root`・`create_root`・`modify_root`・`file_limit` だけ（[ADR 0188](0188-aot-random-bytes-and-uuid.md) で `random` を加えた）。ほかのキー（`network`・`timeout_ms` など）があると、`shiki run` は実行前に `SHK-I005: invalid policy: native programs take only files, read_root, create_root, modify_root, file_limit and random, not timeout_ms` で止まる。黙って無視すると、インタープリターで有効だった制限が外れたように見えるからである。値の誤り（ルートがない、`files` と `read_root` の併用、`file_limit` の範囲外）はインタープリターと同じ `SHK-I005` になる。
- ポリシーがなければ、インタープリターと同じくすべてのファイル操作が `SHK-R011: permission denied: Fs.read_text` で止まる。
- 実行ファイルに直接渡したポリシーが読めない場合は `error: invalid policy: …` を出して終了コード 2 で終わる。
- ファイル操作を使うプログラムは、cap-std などを Cargo の機能 `files` でリンクするので、ほかの機能と同じく `shiki runtime fetch` が必要になる。使わないプログラムの生成コードと依存は変わらない。
- `shiki build --policy` と `shiki profile --target native --policy` は使い方の誤りのままにする。権限はビルドではなく実行に渡す。

### WASM のファイル操作

WASM では `Fs` の操作を従来どおり `SHK-B001: Fs.read_text requires the native interpreter or --target native` にする。

- cap-std と、その下の io-extras・fs-set-times は wasm32-wasip1 では nightly の `wasi_ext` を必要とし、安定版のツールチェーンではビルドできない。
- WASM の実行に使う Node.js の `node:wasi` は、ドキュメントでファイルシステムの安全性を一部の WASI ランタイムほどは保証しないと明記しており、ランナーも `preopens` を空にしている。WASI の preopen の上でインタープリターと同じ検査（シンボリックリンク、作成だけの権限、一時ファイル）をし直す実装は、この ADR では扱わない。

### タスクを囲むハンドラー

ハンドラーがタスクを囲むと、生成コードはそのタスクを `handled(frames, job)` で包む。

- `frames` は操作名とコールバックの組。`Op.handle(task, handler)` は 1 組、`Clock.handle(task, now, nanos, sleep)` は `Clock.now_millis`・`Clock.monotonic_nanos`・`Task.sleep` の 3 組である（インタープリターと同じ `check::effects::substitutions` の表を使う）。
- 包まれたタスクをポーリングする間だけ、組を同期のハンドラー（ADR 0154）と同じ動的スコープの表に積み、ポーリングから戻る前に外す。協調的スケジューラーでは、同じスレッドで進むほかのタスクにハンドラーが漏れない。`Task.join`・`Task.zip`・`Task.all` の子は親のポーリングの中で進むので、インタープリターがワーカーに設定を渡すのと同じく、囲まれた子すべてに届く。
- インタープリターと同じ順に評価する。先にタスクを準備し（引数を評価し）、次にコールバックを評価する。準備のときに評価される引数は差し替えの範囲外である。
- 最も内側のハンドラーが答える。ハンドラーの中で同じ操作を行うと、ひとつ外側に届く。
- `Clock.now_millis`・`Clock.monotonic_nanos`・`Task.sleep`・`Fs.read_text`・`Fs.read_bytes` は、タスクの開始時に表を見て、ハンドラーがあればコールバックを呼び、なければ実際の操作を行う。`Task.timeout` の期限と取り消しは実際の時計で数える。
- 差し替えた結果の検査はインタープリターと同じ。`Random.bytes` の個数が 0〜65536 の外なら `Err("expected a random byte count of 0..65536")`、返したバイト列が範囲外なら `Err("byte outside 0..255")`、個数が違えば `Err("random byte count mismatch")`。

### ホストのない操作

`Uuid.v4`・`Random.bytes`・`Http.get`・`Http.request` はネイティブと WASM に実装がなく、WASM では `Fs` の操作もない。これらは、ハンドラーが囲むタスクの式の中に直接書いた場合（`Task.join` などの引数と `Task.all` のワーカーのクロージャを含む）にだけ受け付ける。その位置では必ずハンドラーが答え、ホストに届かないからである。

ハンドラーが囲む非同期関数の中で呼ぶ場合は、呼び出し位置の `SHK-B001` のままにする。ハンドラーがあるかどうかは実行時に決まり、ビルド時の `SHK-B001` を実行時のエラーに変えるのは別の設計判断になるからである。`Db.handle` も同じで、`Db.*` の操作がネイティブと WASM にないので `SHK-B001` のままである。`Uuid.v4` と `Random.bytes` は [ADR 0188](0188-aot-random-bytes-and-uuid.md) でネイティブと WASM に実装し、ハンドラーが囲む非同期関数の中でも差し替わる。

JavaScript と Playground は変えない（タスクを囲むハンドラーは従来どおり `SHK-B001`）。

## 影響

- これまで `SHK-B001` で止まっていたプログラムが通るだけで、すでに動いていたプログラムの結果は変わらない。
- ファイル操作を使うネイティブの実行ファイルは、最初の引数が `--policy` ならそれを権限として読む。
- 確認は `tests/conformance/task-handlers.shiki` と `examples/host-effects.shiki`（interpreter・native・wasm の比較）、`crates/shiki-cli/tests/fixtures/files.shiki`（3 つのポリシーで interpreter と native の出力、終了コード、実行後のディレクトリを比較）で行う。
