# ADR 0186 — ネイティブと WASM の AOT で `Mutex`・`Semaphore`・`Atomic` を動かす

採用。対象はネイティブ AOT と WASM AOT の完全なランタイム（`portable` の協調的スケジューラー）、Playground の評価器、インタープリターの `Atomic`（共有する部分だけ）。言語の意味、構文、予約語、演算子、prelude の名前は変えない。[ADR 0181](0181-aot-channels.md) が対象外とした `Mutex`・`Semaphore`・`Atomic` に対応する（Issue #221）。

```shiki
async fn note(log: Channel[Int], id: Int) -> Result[Unit, String] effects { Async } {
  await Channel.send(log, id)
}

async fn hold(m: Mutex) -> Result[Result[Unit, String], String] effects { Async, Clock } {
  await Mutex.with(m, Task.sleep(100))
}

async fn queued(m: Mutex, log: Channel[Int], delay: Int, id: Int) -> Result[Result[Unit, String], String] effects { Async, Clock } {
  (await Task.sleep(delay))?
  await Mutex.with(m, note(log, id))
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let m = (await Mutex.new())?
  let log = (await Channel.new[Int](4))?
  let _ = await Task.join(hold(m), queued(m, log, 60, 2), queued(m, log, 30, 1))
  println(await Channel.recv(log))
  let total: Mutex[Int] = (await Mutex.new(10))?
  println(await Mutex.with(total, fn(n: Int) { (n + 5, n) }))
  println(await Mutex.with(total, fn(n: Int) { (n, n) }))
  let scale: Atomic[F64] = (await Atomic.new(0.0))?
  println(await Atomic.compare_exchange(scale, -0.0, 1.0))
  Ok(())
}
```

```text title="実行結果（interpreter・native・wasm）"
Ok(Some(1))
Ok(10)
Ok(15)
Ok(false)
```

## 背景

`Mutex.new`・`Mutex.with`・`Semaphore.new`・`Semaphore.with`・`Atomic.*` と、それらを使う `std.sync` の関数は、`--target native` と `--target wasm` では呼び出し位置の `SHK-B001: Mutex.new requires the native interpreter` などでビルドが止まった。ADR 0181 でチャネルを協調的スケジューラーに載せたが、ロックの待ちとチャネルの待ちをまとめてデッドロックとして数える必要があるため、ロックは残していた。

## 決定

### 操作と結果

`portable` が、インタープリターの `host/sync.rs` と同じ結果と文言でロックとアトミックを実装する。

- **`Atomic`**: 値を 1 語で持つ型（`atomic.rs`）をインタープリターと共有する。`fetch_add` は 64 ビットの範囲を超えると値を変えずに `Err("atomic integer overflow")`、`compare_exchange` はビット列で比べる（`0.0` と `-0.0` は別、同じビット列の NaN は等しい）。
- **`Mutex.new()` と `Semaphore.new(n)`**: 許可の数が 1 と `n` の門。`n` が 1〜1024 の外なら `Err("expected a capacity of 1..1024")`。
- **`Mutex.with(lock, task)`・`Semaphore.with(gate, task)`**: 許可を得てからタスクを動かし、終わったら（失敗や取り消しでも）許可を返す。結果は `Ok(タスクの値)`、許可を得られなければ待ちの `Err`。
- **`Mutex.new(initial)` と `Mutex.with(m, update)`**: 状態はチャネルの 1 通と同じ規則（64 KiB の上限、`ownership.rs` の循環と深さ 512 の検査）で持つ。状態が持つチャネルとほかの `Mutex[T]`、チャネルが運ぶ `Mutex[T]` は 1 つの所有のグラフに入る。`update(state)` は許可を持ったまま同期的に呼ぶ。返した次の状態を検査し、範囲が取り消されていれば `Err("task cancelled")`、検査に通れば入れ替えて `Ok(結果)`。`update` のトラップ（`Task.timeout` による取り消しを含む）と検査の誤りでは前の状態を保つ。
- 生成コードは、第 1 引数の型が `Mutex[T]` なら第 2 引数を関数として、それ以外はタスクとして評価する。どちらも許可を取る前に評価する（インタープリターと同じ順序）。`Task.join` などの組、`Task.timeout`、`Task.all` のクロージャーの中でも使える。
- 操作の開始時と終了時に範囲が取り消されていれば、ほかのタスクと同じく `SHK-R009: task cancelled` で止まる。

### 許可の順序

門は空いている許可の数と、待っているタスクの列を持つ。待っているタスクがなく許可が空いていればすぐに取る。そうでなければ列の後ろに並び、列の先頭で許可が空いたときに取る。インタープリターの Tokio のセマフォと同じく来た順で、許可を返した直後に同じタスクが取り直して待ち手を追い越すことはない。`Task.select` に負けたり期限で取り消されたりした待ち手は列から抜ける。

### 待ちとデッドロック

ロックの待ちは ADR 0181 のチャネルの待ちと同じ仕組みを使う。

- 10 秒の上限、`Task.timeout` の期限、タスク群の取り消しで `Err("timeout or cancellation")`。
- 許可を返すことは進展として数える。待ち手の列の先頭が抜けて、次の待ち手が空いた許可を取れるときも同じ。
- `Task.timeout` の外で待つロックとチャネルの待ちは、どれも行き詰まりの数に入る。進めるタスクがなく、タイマーもなければ、`Err("deadlock: every task is waiting on a channel or lock")` を返す。
- **報告する待ち**: 行き詰まりを検出したときに待っていたすべての待ちが報告する。同じポーリングで先に報告したタスクが許可を返しても、その許可を待っていたタスクも報告する。インタープリターでは、行き詰まりを知らせる通知がすべての待ちに同時に届き、許可が返る前に報告するためである。ADR 0181 のチャネルの待ちもこの規則に揃えた（従来は、先に報告したタスクの送信や `close` で進めるようになった待ちは報告しなかった）。インタープリターではスレッドの順でどちらにもなりうる場合があり、AOT の結果はその 1 つである。

### Playground

Playground の評価器も同じ `portable` のロックを使うので、`Mutex`・`Semaphore`・`Atomic` が Playground でも動く。

## 互換性

- `Mutex`・`Semaphore`・`Atomic` と `std.sync` のそれらの関数を使うプログラムが `--target native` と `--target wasm`、Playground でビルドでき、インタープリターと同じ出力になる。従来は `SHK-B001` だった。
- デッドロックの報告は ADR 0181 と同じくインタープリターより早い。
- インタープリターの動作は変わらない（`Atomic` の実装を共有のモジュールに移しただけ）。JavaScript は変えない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `tests/conformance/lock-scheduling.shiki`（インタープリター、ネイティブ、WASM で照合）: 引数の順と逆に並んだ待ち手が来た順にロックを取ること、許可を返したタスクが待ち手を追い越さないこと、`Task.select` で取り消された待ち手が列から抜けること、`Task.timeout` が終わらせたタスクの許可が返ること、`Semaphore` の中のタスクが許可の数を超えないこと、`Mutex[T]` の状態とチャネルの循環、`Mutex[T]` の鎖の深さの上限、64 KiB を超える初期値。
- `crates/shiki-cli/tests/fixtures/locks.shiki`（JavaScript のために書かれたロックとアトミックの照合）を `backends.rs` の `differential_execution` に加え、ネイティブと WASM でもインタープリターと照合する。
