# ADR 0136 — 待ち時間の上限をポリシーで延ばし、デッドロックを即座に報告する

採用。対象はネイティブ CLI の標準インタプリタの `Channel.send`・`Channel.recv`・`Channel.select`・`Mutex`・`Semaphore` の待ちと `Task.sleep`、JavaScript の `Task.sleep` と `Http.get`。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let c = (await Channel.new[Int](1))?
  println(await Channel.recv(c))
  Ok(())
}
```

```text title="実行結果"
Err("deadlock: every task is waiting on a channel or lock")
```

## 背景

チャネルとロックの待ち、`Task.sleep` の上限は 10 秒に固定されていた。ポリシーの `timeout_ms` は通信と子プロセスにだけ効き、`timeout_ms: 20000` を指定しても 12 秒後に届く値を `Channel.recv` で受け取れなかった。`Task.sleep(10001)` は理由を示さずに `Err("duration exceeds 10 seconds")` を返した。誰も送信できないチャネルを待つと、10 秒止まってから `Err("timeout or cancellation")` という一般的なエラーになり、デッドロックであることがわからなかった（issue #204）。

## 決定

- **上限**: 待ちと `Task.sleep` の上限は `max(10000, timeout_ms)` ミリ秒とする。既定は従来どおり 10 秒で、`timeout_ms` を大きくすると最大 600000 ミリ秒まで延びる。`timeout_ms` を 10000 より小さくしても通信と子プロセスの待ちだけが短くなり、この上限は 10 秒のまま（既存のポリシーで `Task.sleep` が失敗し始めないようにするため）。
- **`Task.sleep` のエラー**: 上限を超える時間は `Err("duration exceeds 10 seconds; raise timeout_ms in the policy")` のように上限と対処を示す。秒で割り切れない上限は `N ms` と書く。
- **デッドロック**: 実行中のタスクのうち、チャネル・ロック・子タスクを待っていないものを「進めるタスク」と数える。進めるタスクがなく、どの送受信・ロック取得も成功しない状態が 200 ミリ秒続くと、待っているすべての操作が `Err("deadlock: every task is waiting on a channel or lock")` を返す。`Task.sleep`、通信、計算中のタスクは進めるタスクに数える。200 ミリ秒の猶予は、起こされたがまだスケジュールされていないタスクを誤ってデッドロックとみなさないためのもの。
- **JavaScript**: `--policy` の `timeout_ms`（1〜600000）を受け付け、`Task.sleep` の上限と `Http.get` の中止時間に使う。チャネルとロックは従来どおり JavaScript では使えない（SHK-B001）。WASM と Playground の `Task.sleep` の上限は 10 秒のまま。

## 実装

- `host::Control` に共有の `Waits` を持たせる。`Task.join`・`Task.all`・`Task.select` の子スレッドの数、待っているスレッドの数、送受信とロック取得の成功回数を数える。親スレッドは子の終了を待つあいだ待ち状態に数える。待ちの数は drop ガードで戻すので、タイムアウトや中止で待ちが打ち切られても数がずれない。
- 実行開始時に `Policy::wait_limit()` から上限を設定し、`Control::interrupt` と `Task.sleep` が参照する。

## 互換性

デッドロックしていたプログラムは 10 秒後の `Err("timeout or cancellation")` の代わりに約 0.2 秒後に新しいエラーを返す。`Task.sleep` の上限超過のエラー文が変わる。`timeout_ms` が 10000 以下のポリシーの動作は、これ以外は変わらない。

## 試験

`crates/shiki-interpreter/tests/concurrency.rs` で、送信者のいないチャネルの待ち、2 つのタスクの同時のデッドロック、一部のタスクだけが受け取れる場合、5 秒以内に報告されること、`timeout_ms` による `Task.sleep` の上限の変化と 10 秒の下限を確かめる。
