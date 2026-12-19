# ADR 0323 — タスク式としての Task.timeout

採用。Issue #328。ADR 0047・0166・0170・0186・0289・0310 を補う。

## 決定

`Task.timeout(ms, task)` は、結果が `T` のタスクを受け取り、
`Result[T, String]` を返すタスク式である。開始前のタスクを変数に保存したり、
スコープの外へ返したりすることはできない。引数の `ms` は `Int` である。

```shiki
await Task.join(Task.timeout(20, a()), Task.timeout(200, b()))
await Task.timeout(200, Task.timeout(20, a()))
await Mutex.with(m, Task.timeout(20, a()))
await Clock.handle(Task.timeout(50, a()), now, nanos, sleep)
```

- `join`、`select`、`zip` の各引数、`Task.all(xs, n, fn(x) { Task.timeout(ms, work(x)) })`
  のワーカー、無型の Mutex と Semaphore の `with`、効果ハンドラーの内側で使える。
  `Task.join([a(), b()])` は可変長形式と同じ 2〜32 個のタスクを取る。
  角括弧はリテラルに限り、タスクの配列値を作らない。
- 期限に達したスコープだけが取り消しを `Err("timeout")` に変換する。
  内側が先なら `Ok(Err("timeout"))`、外側が先または同時なら外側の
  `Err("timeout")` になる。子の通常の `Err` も結果の一部として保持する。
- 親の取り消しと `select` の敗者は、途中の期限で成功に変換しない。
  子の `defer` と `errdefer` を巻き戻してから許可を返す。
  `Mutex.with(m, Task.timeout(...))` の計時は許可を得てから始まる。
  逆に `Task.timeout(ms, Mutex.with(...))` は許可待ちも含む。
- 負数は `Err("negative timeout")`、符号付き 64 ビットのナノ秒に変換できない値や
  実時計の期限を表せない値は `Err("invalid timeout")`。ゼロなら子を開始しない。

## 実装と互換性

Stage 2 の推論はタスクの結果型を再帰的に包む。ホスト経由の実行では、
リンク済みの構文木を凍結済み Stage 0 の検査前に正規化する。
内側から順に非同期関数を生成し、通常の呼び出しの引数と期限を呼び出し元で評価する。
総称型や複合タスクなど周囲の推論が必要な場合はローカルの非同期クロージャーを使う。
生成した箇所の診断は元の式に対応させる。Stage 0 のシード自体は変更しない。

WasmGC は ADR 0289 の閉じた状態機械で表せる式に限る。
2 要素の `Task.zip` は各子の結果を異なる型のまま組に保存する。
仮想時計の進め方は ADR 0324、実行例は
`crates/shiki-cli/tests/timeout_and_virtual_clock.rs` にある。
