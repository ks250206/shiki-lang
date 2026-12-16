# ADR 0181 — ネイティブと WASM の AOT でチャネルを動かす

採用。対象はネイティブ AOT と WASM AOT の完全なランタイム（`portable` の協調的スケジューラー）、Playground の評価器、インタープリターのチャネルの記録（共有する部分だけ）。言語の意味、構文、予約語、演算子、prelude の名前は変えない。Issue #221 の「native と wasm で使えない：Channel」に対応する。

```shiki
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

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let numbers = (await Channel.new[Int](1))?
  println(await Task.zip(produce(numbers), total(numbers)))
  println(await Channel.recv(numbers))
  let empty = (await Channel.new[Int](1))?
  println(await Channel.recv(empty))
  Ok(())
}
```

```text title="実行結果（interpreter・native・wasm・js）"
(Ok(()), Ok(3))
Ok(None)
Err("deadlock: every task is waiting on a channel or lock")
```

## 背景

`Channel.new`・`send`・`recv`・`select`・`close` は、インタープリターと JavaScript（[ADR 0172](0172-javascript-tasks-codecs-and-channels.md)）では動くが、`--target native` と `--target wasm` では呼び出し位置の `SHK-B001: Channel.new requires the native interpreter` でビルドが止まった。ネイティブと WASM の AOT は、`Task.join`・`Task.zip`・`Task.all`（[ADR 0170](0170-task-all-worker-closures.md)）を 1 つのスレッドで順に進める `portable` のスケジューラーで動かしており、チャネルの待ちとデッドロックの検出がなかった。

## 決定

### 操作と上限

`portable::channel` がインタープリターの `host/sync.rs` と同じ規則でチャネルを実装する。

- 容量は 1〜1024（外れると `Err("expected a capacity of 1..1024")`）、`select` は 1〜32 本（`Err("expected 1..32 channels")`）。
- 1 通と 1 本の待ち行列の大きさは 64 KiB まで。大きさの数え方、チャネルを運ぶ値の循環（`cyclic resource ownership`）と深さ 512 の上限（`resource ownership is too deep`）は、インタープリターと同じコード（`ownership.rs`）で数える。インタープリターの `host/sync/storage.rs` はこの共有のコードを使うように書き換えた。動作は変わらない。
- 閉じたチャネルへの送信は `Err("channel closed")`、閉じて空のチャネルからの受信は `Ok(None)`。2 回目の `close` は `Ok(())`。
- 待ちは `Task.timeout` の期限、タスク群の取り消し（失敗や `Task.select` の決着）、10 秒の上限で `Err("timeout or cancellation")` になる。ネイティブと WASM にはポリシーがないので、上限は `Task.sleep` と同じ 10 秒に固定である。
- 操作の開始時に取り消されていれば、ほかのタスクと同じく `SHK-R009: task cancelled` で止まる。

### 待ちとデッドロック

スケジューラーは根のタスクを繰り返しポーリングし、ポーリングのたびに次を数える。

- 完了したチャネルの操作（送受信と `close`）の数。
- `Task.timeout` の外でチャネルを待っているタスクの数。`Task.timeout` の中の待ちは期限で先へ進めるので数えない（[ADR 0136](0136-wait-limits-and-deadlock-detection.md) と同じ）。

1 回のポーリングで根が終わらず、チャネルの操作が 1 つも完了せず、`Task.sleep`・`Task.timeout`・ループの譲り（`checkpoint`）などのタイマーが 1 つもなく、チャネルを待つタスクがあれば、どのタスクも進めない。次のポーリングで、その間に状態が変わっていなければ、`Task.timeout` の外で待っているすべての操作が `Err("deadlock: every task is waiting on a channel or lock")` を返す。インタープリターのスレッドの数え方とは手段が違うが、報告する状況は同じである。

- 計算中のタスクや `Task.sleep` 中のタスクがあるあいだは報告しない。それらが終わった後もほかのタスクが待っていれば報告する（`Task.join(待つタスク, 眠るタスク)` は眠るタスクの終了後に報告する）。
- インタープリターは 200 ms のあいだ変化がないことを確かめてから報告するが、AOT では 1 つのスレッドがすべてのタスクを見ているので、すぐに報告する。結果は同じで、待つ時間だけが短い。
- チャネルの状態が変わったポーリングの後は、待つタスクが進めるかもしれないので、タイマーを待たずにすぐ次をポーリングする。

### 実装

- `backend.rs` は `Channel.*` のタスクを `portable::channel` に下ろす。引数はほかのタスクと同じく、タスクを作る時点で評価する。
- チャネルは `Value::Handle("Channel", …)` に入れる。WASM の値にもこの列挙子を加えた（表示は従来どおり `<Channel>`）。
- 所有の記録はスレッドごとの表に持ち、チャネルが解放されたときに辺を消す。
- Playground の評価器も同じ `portable::channel` を使うので、Playground でもチャネルが動く。

## 対象外とした項目

- **`Mutex`・`Semaphore`・`Atomic`**: ネイティブと WASM では従来どおり `SHK-B001`。`Mutex.with` などはタスクを囲む形で、ロックの待ちとチャネルの待ちをまとめてデッドロックとして数える必要があり、この ADR では扱わない。[ADR 0186](0186-aot-locks-and-atomics.md) で対応した。
- **ポリシーの `timeout_ms`**: ネイティブと WASM の実行には `--policy` がないので、待ちの上限は 10 秒のまま。

## 互換性

- `Channel` を使うプログラムが `--target native` と `--target wasm` でビルドでき、インタープリターと同じ出力になる。従来は `SHK-B001` だった。
- デッドロックの報告がインタープリターより早い（約 200 ms 早い）。出力は変わらない。
- インタープリターと JavaScript の動作は変わらない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `tests/conformance/channel-scheduling.shiki`（インタープリター、ネイティブ、WASM で照合）: `Task.timeout` の中の待ち、`select` と遅れて届く値、3 段のパイプライン、すべてのタスクが待つときにどの待ちもデッドロックを報告すること、計算中のタスクがある間は報告しないこと、`Task.all` のワーカーの送受信、デッドロックするタスク群を囲む `Task.timeout`、`Task.select` で負けたタスクの待ち、古いリンクを解放するチャネルの鎖（200 段）。
- `crates/shiki-cli/tests/fixtures/channels.shiki` を `backends.rs` の `differential_execution` に加え、ネイティブと WASM でもインタープリターと照合する（容量、64 KiB の上限、`Char` と文字列の大きさ、循環と深さの上限、閉じたチャネル、`Task.timeout`・`Task.select`・`Task.join` との組み合わせ）。
