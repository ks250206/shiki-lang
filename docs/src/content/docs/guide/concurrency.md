---
title: チャネル・同期とネットワーク
description: 容量付きのチャネルで値を渡し、複数のタスクを待ちます。ローカルで HTTP サーバーを動かし、DNS・HTTPS・TCP に必要な権限を確認します。
---

[HTTP・ネットワークの対応表とクライアント例](../../reference/http/)

[非同期処理と外部アクセス](../async/) の続きです。CLI のインタプリタで実行します。タスク間の共有には `Async`、通信には `Async` と `Network` が必要です。接続先や待受先は実行時のポリシーで別々に許可します。

## 送る側と受け取る側を分ける

`Channel.new(1)` は文字列を1件置けるキューを作ります。送信側が先に2件目を送ろうとすると、受信側が1件目を取り出すまで待ちます。この仕組みで、受信側に合わせて送信の速さを調節できます。

```shiki title="examples/concurrency.shiki"
async fn send(out: Channel) -> Result[Unit, String] effects { Async } {
  (await Channel.send(out, "A"))?
  (await Channel.send(out, "B"))?
  await Channel.close(out)
}

async fn receive(input: Channel) -> Result[Unit, String] effects { Async, Console } {
  println((await Channel.recv(input))?)
  println((await Channel.recv(input))?)
  println((await Channel.recv(input))?)
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let queue = (await Channel.new(1))?
  let jobs = await Task.join(send(queue), receive(queue))
  jobs[0]?
  jobs[1]
}
```

```text title="実行結果"
Some(A)
Some(B)
None
```

容量は1〜1024件で、キュー内の文字列は UTF-8 で合計64 KiBまでです。`Channel.close` の後も、受信側は残った分を送信順に取り出せます。空になると `Ok(None)` が返り、それ以降の送信は `Err` になります。

## 複数の入力から1つ選ぶ

`Channel.select` は最大32個のチャネルを先頭から調べ、受信できた1件だけを取り出します。戻り値の先頭は0から始まる位置です。閉じたチャネルの `None` を受け取ったら、次の候補から外してください。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let a = (await Channel.new(1))?
  let b = (await Channel.new(1))?
  (await Channel.send(b, "ready"))?
  println(await Channel.select([a, b]))
  println(await Task.timeout(10, Channel.recv(a)))
  Ok(())
}
```

```text title="実行結果"
Ok((1, Some(ready)))
Err(timeout)
```

`Task.select(f(), g())` は同じ戻り値型のタスクを2〜32個開始し、最初に完了したタスクの位置と結果を返します。他のタスクには中止を伝えて終了を待ちます。完了済みの送信や書き込みは取り消せません。複数のチャネルで受信を競わせると、複数の値を取り出す可能性があります。1件だけ取り出す用途には `Channel.select` を使います。

## 共有する処理に上限を設ける

`Mutex.with` は同じロックを使う処理を1つずつ実行します。`Semaphore.with` は同時に処理できる数を指定できます。対象は第2引数のタスク本体です。引数はロックを取る前に評価します。

```shiki
async fn count(n: Atomic) -> Result[Unit, String] effects { Async } {
  let _ = (await Atomic.fetch_add(n, 1))?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let n = (await Atomic.new(0))?
  let gate = (await Semaphore.new(2))?
  let jobs = await Task.join(
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n))
  )
  for job in jobs { job?? }
  println(await Atomic.load(n))
  Ok(())
}
```

```text title="実行結果"
Ok(3)
```

`with` は待機の失敗も表すため、タスクが `Result` を返す場合は二重の `Result` になります。成功・失敗・中止のどの場合も終了時にロックを解放します。待機は標準で最長10秒です。短い期限は `Task.timeout(ms, Mutex.with(lock, work()))` のように指定します。

| 操作 | 成功時の値 |
| --- | --- |
| `await Mutex.new()` | 1つのタスクだけを通すロック |
| `await Semaphore.new(n)` | 最大 `n` 個のタスクを通すセマフォ。1〜1024を指定 |
| `await Atomic.new(n)` | 共有できる `Int` のカウンター |
| `await Atomic.load(counter)` | 現在値 |
| `await Atomic.fetch_add(counter, delta)` | 加算前の値。オーバーフロー時は変更せず `Err` |
| `await Atomic.compare_exchange(counter, old, next)` | 現在値が `old` で、`next` に変更できたら `true` |

## ローカルで1件だけ HTTP に応答する

次のサーバーはループバックで1件の HTTP/1.1 リクエストを受け付け、応答後に終了します。ハンドラーはメソッド、クエリを含むパス、本文を受け取る純粋な関数です。本文は UTF-8 の文字列で、送受信とも64 KiBまでです。

```shiki title="examples/http-server.shiki"
fn respond(method: String, path: String, body: String) -> String {
  if path == "/echo" { body } else { method + " " + path }
}

async fn main() effects { Async, Network, Console } {
  println(await Http.serve_once("127.0.0.1:8080", respond))
}
```

```text title="実行結果"
Err(permission denied: Http.serve_once)
```

既定では待受が許可されていません。リポジトリの `examples/loopback.json` は `{"listen":["127.0.0.1:8080"]}` だけを許可します。1つ目の端末で実行します。

```sh
shiki run examples/http-server.shiki --policy examples/loopback.json
```

10秒以内に、別の端末から次のリクエストを送ると `hello` が返ります。

```sh
curl --data 'hello' http://127.0.0.1:8080/echo
```

GET と POST を受け付けます。待受は `listen` に明示したループバックのアドレスとポートに限ります。同じコンピューター上のほかのプロセスも接続できる点に注意してください。

## DNS・HTTPS・TCP を使う

次のポリシーは、開発用サーバーが `localhost` の証明書を持ち、ローカルの8443番で待っている場合の例です。

```json
{
  "dns": ["localhost"],
  "network": ["127.0.0.1:8443"],
  "tls": [{ "name": "localhost", "address": "127.0.0.1:8443" }]
}
```

- `await Dns.resolve("localhost", 8443)` は OS の名前解決を使い、`network` にも含まれる接続先を `Array[String]` で返します。許可先が1つもなければ `Err` です。
- `await Https.get("localhost", "127.0.0.1:8443", "/")` は指定したアドレスに直接接続し、証明書の信頼性とホスト名を検証します。信頼の起点は既定で WebPKI の公開ルートです。開発用の独自 CA を使う場合は `tls` の項目に `ca_der` としてその CA 証明書の DER バイト配列を指定します。その接続では指定した CA だけを信頼します。リダイレクトは追いません。
- `await Tcp.connect(addr)` は `network` にある接続先との平文 TCP ストリームを返します。`await Tcp.write(stream, [65, 66])` はバイト列を送り、`await Tcp.read(stream, 1024)` は最大1024バイトを受け取ります。空の配列は入力の終わりです。1回の読み書きは64 KiBまでで、書き込み途中の中止では一部だけ届くことがあります。`await Tcp.close(stream)` は共有している全員の接続を閉じます。
