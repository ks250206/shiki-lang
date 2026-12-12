---
title: 非同期処理と外部アクセス
description: async 関数を並行実行し、期限を設定します。必要な権限だけを実行時に渡して SQLite や通信を使います。
---

[CLI](../start/) の標準インタプリタで試します。コンパイル先の Wasm・ネイティブとブラウザの Playground は、非同期処理の実行に対応していません。

## 2つの計算を待つ

`async fn` の戻り値の型は、`await` で待った後の値の型です。次の例では、2つの計算を並行して実行し、両方が終わってから合計を問い合わせます。

```shiki title="examples/async.shiki"
async fn square(n: Int) -> Int effects { Async } {
  n * n
}

async fn main() effects { Async, Console, Database } {
  let pair = await Task.join(square(4), square(5))
  println(pair)
  println(await Sql.query_int("SELECT ?1 + ?2", [pair[0], pair[1]]))
}
```

```text title="実行結果"
[16, 25]
Err(permission denied: Sql.query_int)
```

`Task.join` は戻り値が同じ型の2つのタスクを受け取り、引数順の配列を返します。引数は左から順に一度だけ評価します。片方でアサーション違反などが起きると、もう片方も中止して終了を待ちます。`Err` は通常の戻り値なので、もう片方の処理は続きます。

タスクは `await square(4)` のように直接待つか、`Task.join` や `Task.timeout` に直接渡します。変数への保存や再利用はできません。`Result` を `?` で伝播するときは `(await fetch())?` と書きます。

## 実行時の権限を渡す

`effects` は関数が行う操作の宣言です。外部アクセスは実行者が JSON ファイルで許可します。次を `local.json` に保存します。

```json
{ "sqlite": true }
```

```sh
shiki run examples/async.shiki --policy local.json
```

今度は `[16, 25]` と `Ok(41)` が表示されます。SQL の `?1` と `?2` に整数を束縛しています。問い合わせごとに新しいメモリ内データベースを開きます。読み取り専用で、整数1行1列が必要です。

## 待ち時間を制限する

```shiki
async fn main() effects { Async, Clock, Console } {
  println(await Task.timeout(10, Task.sleep(1000)))
}
```

```text title="実行結果"
Err(timeout)
```

時間はミリ秒で指定します。期限に達するとタスクに中止を伝え、後始末を待ちます。終了までの時間は指定値を超えることがあります。成功時の戻り値は `Ok(タスクの戻り値)` です。

## 外部操作の一覧

すべて `Async` と次の表の effect が必要です。成功値を `Ok` で、拒否や外部エラーを `Err(String)` で返します。

| 呼び出し | effect | 許可する JSON のキー |
| --- | --- | --- |
| `Http.get(addr, "/")` | Network | `network` |
| `Tcp.exchange(addr, "ping")` | Network | `network` |
| `WebSocket.exchange(addr, "/", "hello")` | Network | `network` |
| `Rpc.call_int(addr, "add", [40, 2])` | Network | `network` |
| `Sql.query_int("SELECT ?1", [42])` | Database | `sqlite` |
| `Process.run("/bin/echo", ["hello"])` | Process | `processes` |
| `C.abs(-42)` | Unsafe | `c_abs` |
| `Wit.apply(21)` | Unsafe | `wit` |

通信先は `"network": ["127.0.0.1:8080"]` のように IP アドレスとポートを組にして指定します。平文の HTTP/1.1、TCP、WebSocket クライアントを使います。RPC は `/` 宛ての JSON-RPC 2.0 で、整数配列を送り整数を受け取ります。通信や子プロセスは最長10秒、受信は64 KiBまでです。

`"processes": [["/bin/echo", "hello"]]` は実行ファイルの絶対パスと引数が一致した場合だけ起動を許可します。シェルは自動起動しません。許可したプログラム自体は OS の権限で動くため、信頼できるものだけ指定してください。

`examples/host.json` には `C.abs` の許可と、[サンプルの WIT 定義](https://github.com/ks250206/shiki-lang/blob/main/examples/apply.wit) に対応する `examples/apply.wat` の指定もあります。リポジトリのルートから実行してください。受け渡せるのは符号付き64ビット整数1個です。
