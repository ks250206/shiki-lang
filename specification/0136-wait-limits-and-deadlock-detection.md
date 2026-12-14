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
- **デッドロック**: 実行中のスレッド（メインと `Task.join`・`Task.all`・`Task.select` の子）のうち、チャネル・ロック・子タスクを待っていて、かつ最後の状態変化のあとに確認してもなお待つしかないものを「止まっている」と数える。止まっているスレッドの数が実行中のスレッドの数に達したら、待っているすべての操作が `Err("deadlock: every task is waiting on a channel or lock")` を返す（どれが先に返すかは決まっていない）。数え方は次のとおりで、進める見込みのあるタスクを止まっているとみなすことはない。
  - 送受信、`Channel.close`、ロックの取得と解放、子タスクの終了を「状態変化」とする。状態変化が起きるとすべての待ちを数えなおし、各待ちは起こされて再確認してから止まっているものとして数えなおす。起こされたがまだスケジュールされていないタスクは進めるタスクのままなので、それを待つタスクが誤ってデッドロックを報告しない。
  - `Task.sleep`、通信・ファイル・子プロセスなどのホストの待ち、計算中のタスクは止まっているとみなさない。
  - `Task.timeout` の中の待ちは、時間切れでタスクが先へ進めるので止まっているとみなさず、デッドロックも報告しない。
  - 条件が成り立っても 200 ミリ秒のあいだ状態変化がないことを確かめてから報告する。数え方は正確で、この猶予は報告を落ち着かせるためだけのもの。
- **JavaScript**: `--policy` の `timeout_ms`（1〜600000）を受け付け、`Task.sleep` の上限と `Http.get` の中止時間に使う。チャネルとロックは従来どおり JavaScript では使えない（SHK-B001）。WASM と Playground の `Task.sleep` の上限は 10 秒のまま。

## 実装

- `host::Control` に共有の `Waits` を持たせる。実行中の子スレッドの数、止まっているスレッドの数、状態変化の世代を 1 つの `Mutex` で守る。待つ側は確認の前に世代を読み、確認後も世代が変わっていなければ止まっているものとして数える。状態変化は世代を進めて止まっている数を 0 に戻し、`Notify` と `Condvar` で待ちを起こす。数えた待ちは drop ガードで戻すので、タイムアウトや中止で待ちが打ち切られても数がずれない。ロックの許可（`Permit`）は解放時に状態変化を通知する。`Task.join` などの親は子の残り数が 0 になるまで `Condvar` で待ち、子はパニックしても drop ガードで終了を通知する。
- 実行開始時に `Policy::wait_limit()` から上限を設定し、`Control::interrupt` と `Task.sleep` が参照する。

## 互換性

デッドロックしていたプログラムは 10 秒後の `Err("timeout or cancellation")` の代わりに約 0.2 秒後に新しいエラーを返す。`Task.sleep` の上限超過のエラー文が変わる。`timeout_ms` が 10000 以下のポリシーの動作は、これ以外は変わらない。`Task.timeout` の中の待ちはデッドロックとして報告せず、従来どおりその時間切れで終わる。

## 試験

`crates/shiki-interpreter/tests/concurrency.rs` で、送信者のいないチャネルの待ち、2 つのタスクの同時のデッドロック、一部のタスクだけが受け取れる場合、5 秒以内に報告されること、`Task.sleep` 中のタスクや `Task.timeout` の中の待ちを待つタスクがデッドロックを報告しないこと、ロックを持ったまま受信できない場合の報告、`timeout_ms` による `Task.sleep` の上限の変化と 10 秒の下限を確かめる。
