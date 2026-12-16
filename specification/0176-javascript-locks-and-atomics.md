# ADR 0176 — JavaScript で `Mutex`・`Semaphore`・`Atomic` を動かす

採用。対象は JavaScript の出力（`shiki run --target js` と `shiki build --target js` のモジュール）。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let total: Mutex[Int] = (await Mutex.new(10))?
  println(await Mutex.with(total, fn(n: Int) { (n + 5, n) }))
  println(await Mutex.with(total, fn(n: Int) { (n, n) }))
  let gate = (await Semaphore.new(2))?
  println(gate)
  let scale: Atomic[F64] = (await Atomic.new(0.0))?
  println(await Atomic.compare_exchange(scale, -0.0, 1.0))
  Ok(())
}
```

```text title="実行結果"
Ok(10)
Ok(15)
<Semaphore>
Ok(false)
```

## 背景

[ADR 0172](0172-javascript-tasks-codecs-and-channels.md) で JavaScript のチャネルを実装したが、`Mutex`・`Semaphore`・`Atomic` は対象外とし、ビルド時に呼び出し位置の `SHK-B001` になっていた。`std.sync` の `mutex`・`semaphore`・`atomic_*` も同じである。インタプリタはこれらを `host/sync.rs` で実装している。

## 決定

`sync.mjs` に、インタプリタと同じ結果と文言で次を実装する。

- **`Atomic`**: `Atomic.new`・`load`・`store`・`fetch_add`・`compare_exchange`。値は `Int`（BigInt）・`Bool`・`F64` をそのまま持つ。`fetch_add` は 64 ビットの範囲を超えると値を変えずに `Err("atomic integer overflow")`。`compare_exchange` はインタプリタと同じくビット列で比べ、`0.0` と `-0.0` を区別する。JavaScript は 1 本のイベントループで動くため、各操作は分割されず、逐次一貫性を持つ。
- **`Mutex.new()` と `Semaphore.new(n)`**: 許可の数（1 と `n`）を持つ門。`n` が 1〜1024 の外なら `Err("expected a capacity of 1..1024")`。`Mutex.with(lock, task)`・`Semaphore.with(gate, task)` は許可を得てからタスクを動かし、終わったら（失敗や取り消しでも）許可を返す。結果は `Ok(タスクの値)`、許可を得られなければ `Err`。
- **許可の順序**: 待っているタスクがあれば、返された許可はいちばん前の待ち手に直接渡す。tokio のセマフォと同じく来た順で、返した直後に同じタスクがもう一度取り直して待ち手を追い越すことはない。
- **待ち**: チャネルと同じ待ちを使う。上限は `max(10000, timeout_ms)` ミリ秒で `Err("timeout or cancellation")`、範囲の取り消しも同じ文言である。`Task.timeout` の外で待つタスクは行き詰まりの数に入り、進めるタスクがなければ `Err("deadlock: every task is waiting on a channel or lock")` になる（[ADR 0136](0136-wait-limits-and-deadlock-detection.md)）。許可を返すことは進展として数える。
- **`Mutex.new(initial)` と `Mutex.with(m, update)`**: 状態をチャネルの 1 通と同じ規則で持つ。64 KiB の上限（`Char` は型から区別する）、転送できない値、状態が持つチャネルとほかの `Mutex[T]` の所有関係（循環と深さ 512、[ADR 0175](0175-javascript-dropped-channels.md) の回収を含む）を同じ文言で検査する。`update(state)` は許可を持ったまま呼ぶ。返した次の状態を検査し、範囲が取り消されていれば `Err("task cancelled")`、検査に通れば状態を入れ替えて `Ok(結果)` を返す。`update` の失敗（トラップや取り消し）と検査の誤りでは前の状態を保つ。
- **生成コード**: `Mutex.with` と `Semaphore.with` は `Task.timeout` と同じく準備したタスク（`[guarded, …]`・`[updateCell, …]`）になり、`Task.join` などの組の中でも使える。第 1 引数の型が `Mutex[T]` なら第 2 引数を関数として、それ以外はタスクとして評価する。どちらも許可を取る前に評価する。`Task.all` のクロージャーの本体も同じ準備を使い、`fn(i) { Mutex.with(m, work(i)) }` のような本体を書ける。
- 表示は他の資源と同じく `<Mutex>`・`<Semaphore>`・`<Atomic>` である。

## 結果

- `Mutex`・`Semaphore`・`Atomic` と `std.sync` のそれらの関数を使うプログラムが JavaScript でインタプリタと同じ出力になる。
- 行き詰まりのとき、どの待ち手が報告するかはインタプリタでもスレッドの順で変わる（`crates/shiki-interpreter/tests/concurrency.rs` の `sleeping_and_timed_waits_are_not_deadlocks`）。JavaScript では待ち始めた順に決まる。
- ネイティブと WASI の出力では従来どおり `SHK-B001` である。

## 試験

- `crates/shiki-cli/tests/fixtures/locks.shiki`: `crates/shiki-interpreter/tests/concurrency.rs` のロックとアトミックの試験（`Task.timeout` の中のロック、セマフォの許可、比較交換、オーバーフロー、型付きの状態の更新・取り消し・循環・64 KiB の上限）に、`NaN` の比較交換、`Char` の配列の状態、`std.sync` の関数、`Task.all` と `Task.zip` の中のロック、自分が持つロックを待つ行き詰まりを加え、インタプリタと JavaScript で照合する（`javascript.rs` の `compare_execution_and_trap_spans`）。
