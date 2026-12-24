---
title: 独自のエフェクトとホスト操作のテスト
description: 価格の問い合わせを型付きの操作として定義し、時刻・乱数・HTTP・ファイル読み込みをテストの間だけ差し替えます。
---

## 価格の問い合わせを操作にする

合計金額を計算する関数を、商品の値段をどこから取得するか決めずに書いてみます。`effect` の後ろに操作名、引数、戻り値を宣言します。`Price` を呼ぶ関数の `effects` にも同じ名前を入れます。

[Playground で価格を変更して試す](../../playground/?example=price)

```shiki
effect Price(item: String) -> Result[Int, String]

fn total() -> Result[Int, String] effects { Price } {
  Ok(Price("tea")? + Price("cake")?)
}

fn menu(item: String) -> Result[Int, String] {
  if item == "tea" { Ok(300) } else { Ok(450) }
}

fn main() effects { Console } {
  println(Price.handle(total, menu))
  println(Price.handle(total, fn(item: String) { Err("売り切れ " + item) }))
}
```

```text title="実行結果"
Ok(750)
Err("売り切れ tea")
```

`Price.handle(total, menu)` は `total` を一度呼び、計算中の `Price(item)` を `menu(item)` で処理します。引数には関数そのものを渡します。`total()` と書くと、ハンドラーを設定する前に実行されます。

2 回目の計算では、最初の `Price("tea")` で `Err` を返します。`?` がそこで計算を終了するので、ケーキの値段を問い合わせることはありません。

## 一部だけを変更する

ハンドラー内で同じ操作を行うと、ひとつ外側のハンドラーに届きます。次の例は数量の変更だけを内側で処理します。

```shiki
effect Lookup(key: String) -> Int

fn subtotal() -> Int effects { Lookup } {
  Lookup("price") * Lookup("count")
}

fn update(key: String) -> Int effects { Lookup } {
  if key == "count" { 3 } else { Lookup(key) }
}

fn cart() -> Int effects { Lookup } {
  Lookup.handle(subtotal, update)
}

fn main() effects { Console } {
  println(Lookup.handle(cart, fn(key: String) { 700 }))
}
```

```text title="実行結果"
2100
```

`update` が外側の `Lookup` を使うため、`cart` にも `Lookup` が残ります。これを省くと `SHK-E001` です。ハンドラー自身が画面に出力するなら `Console` も必要です。[多相エフェクト](../effects/)の行変数に独自の操作も入れられます。

Stage 2 で同期ハンドラーを試すには、上の例を `price.shiki` に保存して
`shiki run price.shiki --target native --pipeline core` を実行します。
操作を関数値として渡す場合も、呼び出した時点の最も内側の対応が選ばれます。
`effects { | E }` はコールバックの効果が呼び出し時に確定する場合に使えます。
状態を共有する `Cell` の中身は、スカラー、文字列と、それらからなる配列・構造体・列挙型に限ります。
クロージャ、トレイトオブジェクト、入れ子の `Cell` は入れられないため、`Cell` が自分自身を保持することはありません。
タスクを囲むハンドラーやホスト操作の差し替えは、この同期処理の対象外です。

ここまでの同期の操作とハンドラーは、`--target native`・`wasm`・`js` でもインタプリタと同じ結果になります（[ADR 0154](https://github.com/ks250206/shiki-lang/blob/main/specification/0154-user-effects-on-every-backend.md)）。

次の節のタスクを囲むハンドラーとホスト操作の差し替えは、インタプリタと `--target wasm` で同じ結果になります（[ADR 0183](https://github.com/ks250206/shiki-lang/blob/main/specification/0183-aot-files-and-task-handlers.md)）。ネイティブのビルドは、`await` を囲むハンドラーと、`Console.capture`・`Console.handle`・`Fs.handle_read`・`Http.handle`・`Db.handle`・`Random.handle` をまだ変換できず、`SHK-B001` で止まります（[ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md)）。これらを使うテストは `shiki test`、プログラムは `shiki run` で実行してください。

`Uuid.v4`・`Random.bytes` は、WASI でもハンドラーが囲む非同期関数の中で差し替わります。ネイティブと WASI のどちらでも、ハンドラーの外では `--policy` の `random` で OS の乱数を使います（[ADR 0188](https://github.com/ks250206/shiki-lang/blob/main/specification/0188-aot-random-bytes-and-uuid.md)）。WASI に実装のない `Http.get`・`Http.request`（Stage 0 の WASI では `Fs` の操作も）は、`Http.handle(Http.get(...), get)` のようにハンドラーが囲むタスクの式に直接書いたときだけ使え、囲まれた非同期関数の中で呼ぶと `SHK-B001` になります。`Db.handle`、`--target js`、Playground では従来どおり `SHK-B001` です。

## 非同期の処理に決まった値を渡す

`await` の直後では第 1 引数に実行するタスクを書きます。ここでは `Rate` と時刻を差し替え、2 つのタスクが同じ設定を使うことを確認します。

```shiki
effect Rate() -> Int

async fn quote() -> Result[Int, String] effects { Async, Rate, Clock } {
  let day = await Clock.now_millis()?
  Ok(day * Rate())
}

fn now() -> Result[Int, String] { Ok(4) }
fn nanos() -> Result[Int, String] { Ok(0) }
fn sleep(ms: Int) -> Result[Unit, String] { Ok(()) }

async fn main() effects { Async, Console } {
  let rate = 25
  let result = await Rate.handle(
    Clock.handle(Task.join(quote(), quote()), now, nanos, sleep),
    fn() { rate }
  )
  println(result)
}
```

```text title="実行結果"
[Ok(100), Ok(100)]
```

`Async` は残ります。`Clock.handle` は順に `Clock.now_millis`、`Clock.monotonic_nanos`、`Task.sleep` に対応します。同じハンドラー内で開始した `Task.timeout` の期限は、`Task.sleep(n)` が成功すると実時間を待たずに最初の期限まで最大 `n` ミリ秒進みます。失敗した場合は進みません。入れ子の `Clock.handle` はそれぞれ独立した時計を持ちます。

タスクのハンドラーには名前付き関数かその場で書いたクロージャを使います。ワーカーにも設定を渡すので、キャプチャする値には `Send` と `Sync` が必要です。タスクを準備するときに評価される引数は差し替えの範囲外です。

## 外部アクセスをせずに応答を検査する

```shiki
fn get(address: String, path: String) -> Result[String, String] {
  if path == "/menu" { Ok("tea") } else { Err("not found") }
}

fn uuid() -> Result[String, String] { Ok("00000000-0000-4000-8000-000000000001") }
fn bytes(n: Int) -> Result[Array[Int], String] { Err("unused") }

async fn main() effects { Async, Console } {
  println(await Http.handle(Http.get("127.0.0.1:80", "/menu"), get))
  println(await Random.handle(Uuid.v4(), uuid, bytes))
  println(await Fs.handle_read(Fs.read_text("stock"), fn(path: String) { Ok("3") }))
}
```

```text title="実行結果"
Ok("tea")
Ok("00000000-0000-4000-8000-000000000001")
Ok("3")
```

ホスト用のコールバックは同期の純粋な関数です。引数と戻り値は対応する操作と同じ型です。例えば `Http.get` には `fn(String, String) -> Result[String, String]` を渡します。

| タスクの囲み方 | 差し替える操作 |
| --- | --- |
| `Clock.handle(task, now, nanos, sleep)` | `Clock.now_millis`、`Clock.monotonic_nanos`、`Task.sleep` |
| `Random.handle(task, uuid, bytes)` | `Uuid.v4`、`Random.bytes` |
| `Http.handle(task, get)` | `Http.get` |
| `Http.handle_request(task, request)` | `Http.request` |
| `Fs.handle_read(task, read)` | `Fs.read_text` |
| `Fs.handle_read_bytes(task, read)` | `Fs.read_bytes` |

`Http.handle` で `Http.get` を直接囲むと、上の例のように `Network` を省けます。自作の非同期関数を囲む場合、関数内で TCP や HTTPS を使う可能性があるので `Network` は残ります。ファイルの読み込みと `FileSystem` も同じです。差し替えていない操作には通常の権限検査が働きます。

標準インタプリタで [実行例](https://github.com/ks250206/shiki-lang/blob/main/examples/host-effects.shiki) を試すには `shiki run examples/host-effects.shiki` を実行します。

## 実際のクライアントから 404 を受け取るテスト

[HTTP のクライアント](../http-server/)が返すステータス、重複ヘッダー、バイナリ本文を確認します。`web.request` の内部で呼び出す `Http.request` だけを差し替えます。ネットワーク権限は不要です。`web.request` は非同期関数なので、宣言には `Network` が残ります。

```shiki
import std.http
import std.web

fn fake(address: String, method: String, path: String, headers: Array[(String, String)], body: Array[Int]) -> Result[(Int, Array[(String, String)], Array[Int]), String] {
  assert method == "GET" && path == "/missing"
  Ok((404, [("x-tag", "first"), ("x-tag", "second")], [0, 255]))
}

async fn main() -> Result[Unit, String] effects { Async, Console, Network } {
  let request = http.request("GET", "/missing")
  let reply = await Http.handle_request(web.request("127.0.0.1:80", request), fake)?
  println(reply.status)
  println(http.header_values(reply.headers, "X-Tag"))
  println(reply.body)
  Ok(())
}
```

```text title="実行結果"
404
["first", "second"]
[0, 255]
```
