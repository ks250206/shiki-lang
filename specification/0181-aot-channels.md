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

`portable::channel` がインタープリターの `host/sync.rs` と同じ規則でチャネルを実装する。キューの実装は両者で共有する（`channels.rs`）。

- 容量は 0〜1024（外れると `Err("expected a capacity of 0..1024")`）。0 は後述の[ランデブー](#容量-0-のランデブー)になる。`Semaphore.new` と `Broadcast.new` に 0 は使えず、範囲は 1〜1024 のままである。
- `select` は 1〜32 本（`Err("expected 1..32 channels")`）。
- 1 通と 1 本の待ち行列の大きさは 64 KiB まで。大きさの数え方、チャネルを運ぶ値の循環（`cyclic resource ownership`）と深さ 512 の上限（`resource ownership is too deep`）は、インタープリターと同じコード（`ownership.rs`）で数える。インタープリターの `host/sync/storage.rs` はこの共有のコードを使うように書き換えた。動作は変わらない。
- 閉じたチャネルへの送信は `Err("channel closed")`、閉じて空のチャネルからの受信は `Ok(None)`。2 回目の `close` は `Ok(())`。
- 待ちは `Task.timeout` の期限、タスク群の取り消し（失敗や `Task.select` の決着）、10 秒の上限で `Err("timeout or cancellation")` になる。この ADR の協調スケジューラーでは、上限は `Task.sleep` と同じ 10 秒に固定である。[ADR 0352](0352-native-task-executor.md) の実行器で動くネイティブの実行ファイルでは、チャネルの待ちに上限がない。
- 操作の開始時に取り消されていれば、ほかのタスクと同じく `SHK-R009: task cancelled` で止まる。

### 容量 0 のランデブー

2026-12-24 の改訂（#647）。当初は 0 を範囲外のエラーにしていた。`Channel.new[T](0)` は値をためず、送信側から受信側へ直接渡すチャネルを作る。インタープリター、ネイティブ、JavaScript で同じ結果になる。

| 操作 | 相手が待っているとき | 待っていないとき |
| --- | --- | --- |
| `send` | 最も古い受信側に渡して `Ok(())` | 受信側が来るまで待つ |
| `recv` | 最も古い送信側の値を受け取り、送信側を起こす | 送信側が来るまで待つ |
| `try_send` | 渡して `Ok(true)` | `Ok(false)` |
| `try_recv` | 受け取って `Ok(Some(v))` | `Ok(None)` |
| `select`・`select_from` | 走査順で最初に送信側が待つチャネルから受け取る | すべてのチャネルで待つ |

`recv`・`try_recv`・`select` は、取り消された受信側が残した値（後述）があれば、送信側が待っていなくてもそれを先に受け取る。

- `try_send` と `try_recv` の戻り値の型は [ADR 0326](0326-nonblocking-channels-fair-select-watch-and-broadcast.md) から変えない。満杯と空は `Err` ではなく、`Ok(false)` と `Ok(None)` で表す。
- 1 つの受信操作が受け取る値は 1 つだけである。送信側に選ばれた `select` は、その時点でほかのチャネルの待ちから外れる。
- `Channel.len` は 0 を返す。待っている送信側の値も、選ばれた受信側へ渡す途中の値も数えない。
- 送信側に選ばれた受信側が、値を受け取る前に取り消されると、値は次に待つ受信側へ渡る。待つ受信側がなければチャネルに残り、次の受信が最初に受け取る。残っている間は `len` に数える。`try_send` が `Ok(true)` を返した値はこの規則で失われない。
- `close` は待っている送信側を `Err("channel closed")` で、受信側を `Ok(None)` で終わらせる。閉じる前に渡した値は、受信側が取り消されても閉じた後に受け取れる。その途中に来た受信は、値が戻らないと決まるまで待つ。同じ間の `try_recv` は `Ok(None)` を返す。
- 取り消しは、取り消されたタスクが次に動くときではなく、決まった時点で効く。`Task.select` の決着、タスク群の失敗、`Task.timeout` の期限の後は、待っている側がまだ片付いていなくても、相手はその送受信を選ばない。`defer` の後始末の中の送受信は、後始末の猶予が終わるまで選べる。ネイティブの期限は、実行器がロックの中でタイマーを処理した時点で決まる。ネイティブで取り消しが先に決まった送信は、値を渡さずに `Err("timeout or cancellation")` になる。
- 待っている送信が取り消されると、値はチャネルから消える。受信側が受け取った後に送信側が取り消された場合、値は渡っているが、送信側には取り消しが報告される。
- 1 通 64 KiB の上限と、循環・深さの検査は値を差し出した時点で行う。渡す途中の値と残った値の合計も 64 KiB までで、超える `try_send` は `Ok(false)` を返す。待っている送信側の値は合計に数えない。
- この上限のために、受信側が待っていても `send` が待つことがある。その間に来た送信は、上限に収まる小さい値でも追い越さない。`send` は後ろに並び、`try_send` は `Ok(false)` を返す。待っている受信側は最も古い送信側の値を受け取る。
- 送信側または受信側だけが残ると、どちらもデッドロックを報告する。受け渡しが成立していた操作は、デッドロックの検出と重なっても成功になる。待ちが失敗したときは、値の取り下げと受け渡しのどちらが先かをキューのロックの中で決めるので、値が渡ったのに送信側がデッドロックを報告することはない。

[ADR 0289](0289-async-await-and-channel-state-machines.md) の有限の状態機械は、容量 0 を引き続き実行前に拒否する。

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
- **ポリシーの `timeout_ms`**: この ADR の協調スケジューラーは `--policy` を読まないので、待ちの上限は 10 秒のまま。[ADR 0352](0352-native-task-executor.md) の実行器ではチャネルの待ちに上限がなく、`Task.sleep` の上限だけが `timeout_ms` に従う。

## 互換性

- `Channel` を使うプログラムが `--target native` と `--target wasm` でビルドでき、インタープリターと同じ出力になる。従来は `SHK-B001` だった。
- デッドロックの報告がインタープリターより早い（約 200 ms 早い）。出力は変わらない。
- インタープリターと JavaScript の動作は変わらない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `tests/conformance/channel-scheduling.shiki`（インタープリター、ネイティブ、WASM で照合）: `Task.timeout` の中の待ち、`select` と遅れて届く値、3 段のパイプライン、すべてのタスクが待つときにどの待ちもデッドロックを報告すること、計算中のタスクがある間は報告しないこと、`Task.all` のワーカーの送受信、デッドロックするタスク群を囲む `Task.timeout`、`Task.select` で負けたタスクの待ち、古いリンクを解放するチャネルの鎖（200 段）。
- `crates/shiki-cli/tests/fixtures/rendezvous.shiki`（インタープリター、ネイティブ、JavaScript で照合）: 容量 0 の受け渡しを、どちらが先に待つ場合も確かめる。`try_send`・`try_recv`・`select`・`select_from`、取り消し、`close`、デッドロック、64 KiB と循環の上限を含む。渡す途中の取り消しは、`channels.rs` の単体テスト、`shiki-host-providers` の `executor.rs`、`javascript.rs` で順序を固定して確かめる。協調スケジューラーの取り消しは `portable.rs` の単体テストで確かめる。
- `crates/shiki-cli/tests/fixtures/channels.shiki` を `backends.rs` の `differential_execution` に加え、ネイティブと WASM でもインタープリターと照合する（容量、64 KiB の上限、`Char` と文字列の大きさ、循環と深さの上限、閉じたチャネル、`Task.timeout`・`Task.select`・`Task.join` との組み合わせ）。
