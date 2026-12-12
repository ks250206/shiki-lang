---
title: 非同期処理と外部アクセス
description: async 関数を並行実行し、期限を設定します。必要な権限だけを実行時に渡して SQLite や通信を使います。
---

[Playground で非同期処理を試す](../../playground/?example=portable-async)

## 実行先を変えて同じ計算を試す

`async fn` は `await` で待つと宣言した型の値を返します。次の例では、2 個のタスクを開始してから、両方の結果を受け取ります。2 番目のタスクの待ち時間を短くしても、`Task.join` は出力と結果を引数の順に並べます。最後の行では 100 ミリ秒の待機に 5 ミリ秒の期限を設けます。

```shiki title="examples/portable_async.shiki"
async fn square(n: Int, delay: Int) -> Int effects { Async, Clock, Console } {
  defer { println(n) }
  let _ = await Task.sleep(delay)
  n * n
}

async fn main() effects { Async, Clock, Console } {
  let squares = await Task.join(square(4, 20), square(5, 1))
  println(squares)
  println(await Task.timeout(5, Task.sleep(100)))
}
```

```text title="実行結果"
4
5
[16, 25]
Err(timeout)
```

リポジトリのルートから、[実行先](../build/) を切り替えて確かめられます。

```sh
shiki run examples/portable_async.shiki
shiki run examples/portable_async.shiki --target native
shiki run examples/portable_async.shiki --target wasm
```

ネイティブと WASI の生成コード、ブラウザの Playground では、1 つのスレッドがタスクを順に進めます。待機中には別のタスクが進み、Playground はタイマーを待つ間にブラウザに制御を返します。`Task.join`、`Task.select`、`Task.timeout`、`Task.sleep`、`Clock.now_millis`、`Clock.monotonic_nanos` が使えます。中止したタスクの [後始末](../generator/) も、呼び出し元に結果を返す前に実行します。長い同期処理があると、ほかのタスクの開始や中止の検知が遅れることがあります。

## CLI でデータベースを使う

次の例は [CLI](../start/) の標準インタプリタで実行します。ファイル、データベース、ネットワークなどの外部アクセスはネイティブと WASI の生成コードや Playground では利用できません。未対応の操作には、呼び出し位置を示す `SHK-B001` が出ます。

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

`Task.join` は戻り値が同じ型のタスクを2〜32個受け取ります。引数は左から順に一度だけ評価し、子タスクの出力と結果を引数順にまとめます。アサーション違反などで1つが異常終了すると、ほかのタスクにも中止を伝え、すべてのタスクの終了を待ちます。`Err` は通常の戻り値なので、ほかのタスクは処理を続けます。

タスクは `await square(4)` のように直接待つか、`Task.join` や `Task.timeout` に直接渡します。変数への保存や再利用はできません。`Result` を `?` で伝播するときは `(await fetch())?` と書きます。

複数のタスクのうち最初に完了したものを選ぶ方法や、タスク間でデータを受け渡す方法は [チャネル・同期とネットワーク](../concurrency/) を参照してください。

## 実行時の権限を渡す

`effects` は関数が行う操作の宣言です。外部アクセスは実行者が JSON ファイルで許可します。次を `local.json` に保存します。

```json
{ "sqlite": true }
```

```sh
shiki run examples/async.shiki --policy local.json
```

今度は `[16, 25]` と `Ok(41)` が表示されます。SQL の `?1` と `?2` に整数を束縛しています。問い合わせごとに新しいメモリ内データベースを開きます。読み取り専用です。`Sql.query_int` は整数1行1列を受け取ります。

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

3つの処理に共通の期限を設ける場合は、`Task.join` を `Task.timeout` に直接渡します。次の例では、3つの待機をまとめて中止します。

```shiki
async fn main() effects { Async, Clock, Console } {
  let group = await Task.timeout(20, Task.join(
    Task.sleep(1000), Task.sleep(2000), Task.sleep(3000)
  ))
  println(group)
}
```

```text title="実行結果"
Err(timeout)
```

成功時は `Ok` の中に結果の配列が入ります。子タスクの関数内からさらに `Task.join` を呼ぶときは、経路に沿ったタスク数の積が32以下になるようにします。

## SQL と RPC の結果を構造体で受け取る

戻り値の型を書くと、処理系が受信したデータをその型に照らして検査します。次の例はどちらも同じ `Reading` 型を使います。権限を渡さずに実行したときは、どちらも `Err` になります。

```shiki
struct Reading { label: String, voltage: F64 }

async fn main() effects { Async, Database, Network, Console } {
  let rows: Result[Array[Reading], String] = await Sql.query(
    "SELECT 'A' AS label, ?1 * 0.1 AS voltage", [25]
  )
  println(rows)
  let reading: Result[Reading, String] = await Rpc.call(
    "127.0.0.1:8080", "read", [1]
  )
  println(reading)
}
```

```text title="実行結果"
Err(permission denied: Sql.query)
Err(permission denied: Rpc.call)
```

- `Sql.query` は列名とフィールド名を照合し、0行以上の配列を返します。前の `local.json` を使うと1行目に `Ok([Reading { label: A, voltage: 2.5 }])` と表示されます。列の順序は自由です。重複・過不足・型違いが1つでもあると、結果全体が `Err` になります。型名・列名・値を合わせた結果の上限は64 KiBです。
- SQLite の整数は `Int`、実数は有限な `F64`、テキストは `String` か1文字の `Char` に対応します。`Bool` は整数の0か1だけを受け取ります。`NULL` を受け取る列は `Option` で包みます。
- `Rpc.call` は JSON-RPC 2.0 の応答の `result` を [JSON の変換規則](../data-exchange/) に従って検査します。例えば `{"jsonrpc":"2.0","id":1,"result":{"label":"A","voltage":2.5}}` は上の `Reading` に変換できます。

## 外部操作の一覧

すべて `Async` と次の表の effect が必要です。成功値を `Ok` で、拒否や外部エラーを `Err(String)` で返します。

| 呼び出し | effect | 許可する JSON のキー |
| --- | --- | --- |
| [`Ai.generate(prompt)`、`Ai.generate_int(prompt)`](../assist/) | LLM・Network | `ai`・`network` |
| `Http.get(addr, "/")` | Network | `network` |
| `Tcp.exchange(addr, "ping")` | Network | `network` |
| `WebSocket.exchange(addr, "/", "hello")` | Network | `network` |
| `Rpc.call(addr, "read", [1])` | Network | `network` |
| `Rpc.call_int(addr, "add", [40, 2])` | Network | `network` |
| `Sql.query("SELECT ?1 AS id", [42])` | Database | `sqlite` |
| `Sql.query_int("SELECT ?1", [42])` | Database | `sqlite` |
| `Process.run("/bin/echo", ["hello"])` | Process | `processes` |
| `C.abs(-42)` | Unsafe | `c_abs` |
| `Wit.apply(21)` | Unsafe | `wit` |

通信先は `"network": ["127.0.0.1:8080"]` のように IP アドレスとポートを組にして指定します。平文の HTTP/1.1、TCP、WebSocket クライアントを使います。RPC は `/` 宛ての JSON-RPC 2.0 で、整数配列を送ります。`Rpc.call_int` は整数1個、`Rpc.call` は指定した型の値を受け取ります。通信や子プロセスは最長10秒、受信は64 KiBまでです。

`"processes": [["/bin/echo", "hello"]]` は実行ファイルの絶対パスと引数が一致した場合だけ起動を許可します。シェルは自動起動しません。許可したプログラム自体は OS の権限で動くため、信頼できるものだけ指定してください。

`examples/host.json` には `C.abs` の許可と、[サンプルの WIT 定義](https://github.com/ks250206/shiki-lang/blob/main/examples/apply.wit) に対応する `examples/apply.wat` の指定もあります。リポジトリのルートから実行してください。受け渡せるのは符号付き64ビット整数1個です。
