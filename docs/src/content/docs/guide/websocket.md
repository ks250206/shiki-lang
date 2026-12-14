---
title: WebSocket でメッセージをやり取りする
description: ループバックでクライアントとサーバーを動かし、1 本の接続で文字列とバイト列を送受信します。TLS の設定と終了の扱いも確認します。
---

CLI のインタプリタで、サーバーとクライアントを別々に起動します。通信には `Async` と `Network` の効果を宣言し、実行時には接続先や待受先をポリシーで許可します。[チャネル・同期とネットワーク](../concurrency/) の TCP と同じく、アドレスはポート番号付きの IP アドレスです。

## 1 本の接続で 2 往復する

リポジトリのルートで端末を 2 つ開きます。先に次のコマンドでサーバーを起動してください。`server.json` は `{"listen":["127.0.0.1:9086"]}` です。

```sh
shiki run examples/websocket/server.shiki --policy examples/websocket/server.json
```

既定では 10 秒以内に、もう一方の端末でクライアントを起動します。`client.json` は `{"network":["127.0.0.1:9086"]}` です。待受けの時間を過ぎたら、サーバーを起動し直してください。

```sh
shiki run examples/websocket/client.shiki --policy examples/websocket/client.json
```

```text title="サーバーの表示"
Some("Hello")
Some([0, 255])
```

```text title="クライアントの表示"
Some("こんにちは")
Some(("binary", [255, 0]))
None
```

サーバーの `WebSocket.accept("127.0.0.1:9086", "/chat")` は接続を 1 件受け付け、クライアントの `WebSocket.connect("127.0.0.1:9086", "/chat")` はそのパスに接続します。どちらも成功すると `WebSocket` 型の値を返します。次の関数はこの値を使って最初の往復を行います。

```shiki
async fn greet(socket: WebSocket) -> Result[Option[String], String] effects { Async, Network } {
  (await WebSocket.send_text(socket, "Hello"))?
  await WebSocket.recv_text(socket)
}
```

2 往復目では `WebSocket.send` に 0〜255 の整数の配列を渡します。型を指定して送信する `send_text` と `send_binary` も使えます。受信方法は、次のメッセージの種類が分かっているかどうかで選びます。

| 呼び出し | メッセージを受信した場合の例 |
| --- | --- |
| `await WebSocket.recv_text(socket)` | `Ok(Some("Hello"))` |
| `await WebSocket.recv_binary(socket)` | `Ok(Some([0, 255]))` |
| `await WebSocket.recv(socket)` | `Ok(Some(("binary", [0, 255])))` または `Ok(Some(("text", [72, 105])))` |

`recv` はテキストも UTF-8 のバイト列で渡します。例えば `[72, 105]` は `Hi` です。`recv_text` と `recv_binary` は別の種類を受け取ると、その 1 件を消費して `Err` を返します。送信は 1 件 64 KiB、受信は 1 件 `receive_limit`（既定 64 KiB）までです。

サーバーが `WebSocket.close(socket)` を呼ぶと、クライアントの受信は `Ok(None)` で終了します。以降の送信と直接の受信は `Err` になります。両端で `close` を呼んで構いません。テキスト 1 往復だけなら従来の `WebSocket.exchange(address, path, text)` も使えます。

## 受信を繰り返す

`WebSocket.messages` は非同期イテレーター `WebSocketMessages` を返します。`WebSocket.next` が返すメッセージは `recv` と同じ型です。正常に受信が終わると何度呼んでも `Ok(None)` です。

```shiki
async fn display(socket: WebSocket) -> Result[Unit, String] effects { Async, Network, Console } {
  let messages = (await WebSocket.messages(socket))?
  while true {
    match (await WebSocket.next(messages))? {
      Some(frame) => println(frame),
      None => break,
    }
  }
  Ok(())
}
```

直接の受信とイテレーターは同じ接続から順番に読み取ります。クライアント例では `recv_text` で最初のメッセージを受け取るので、`next` で受け取るのは 2 件目です。

## 待ち時間を短くする

1 回の操作の制限時間は既定で 10 秒です。次の関数では受信に 500 ミリ秒の期限を設けます。最初の `?` が期限のエラーを伝え、受信結果が関数の戻り値になります。

```shiki
async fn read_reply(socket: WebSocket) -> Result[Option[String], String] effects { Async, Network } {
  (await Task.timeout(500, WebSocket.recv_text(socket)))?
}
```

同じ接続では 1 回ずつ順番に送受信します。操作中の別の送受信は `Err(WebSocket busy)` になります。通信中のタイムアウトや中止が起きたら、新しい接続を開いてください。中止までに相手に届いたデータを取り消すことはできません。

## TLS を使う

`wss` では、接続先の IP アドレスと証明書で検証する DNS 名を分けて指定します。次の例の DNS 名は証明書の照合に使用します。接続時に名前解決は行いません。

```shiki
async fn open_chat() -> Result[WebSocket, String] effects { Async, Network } {
  await WebSocket.connect_tls("localhost", "127.0.0.1:9086", "/chat")
}

async fn accept_chat() -> Result[WebSocket, String] effects { Async, Network } {
  await WebSocket.accept_tls("127.0.0.1:9086", "/chat")
}
```

クライアント側では `network` に加えて `tls` で名前とアドレスの組を許可します。下の設定は公開 CA の信頼ストアを使います。ローカルで独自の CA を使う場合は、この設定の `tls` の要素に `ca_der` を追加し、CA 証明書の DER バイト列を整数配列で指定してください。`localhost` の自己署名証明書を使う例ではその証明書自体を `ca_der` に指定します。

```json
{
  "network": ["127.0.0.1:9086"],
  "tls": [{"address": "127.0.0.1:9086", "name": "localhost"}]
}
```

サーバー側では `listen` に加えて `tls_listen` に証明書と秘密鍵を設定します。ここではポリシーと同じディレクトリに、`localhost` 用の DER 証明書と暗号化されていない PKCS#8 DER 秘密鍵を用意します。秘密鍵はホストが管理します。

```json
{
  "listen": ["127.0.0.1:9086"],
  "tls_listen": [
    {"address": "127.0.0.1:9086", "certificate": "chain.der", "key": "server.pk8"}
  ]
}
```

テスト用の証明書を一時的に作って両端の動作を確認するには、リポジトリのルートで次を実行します。

```sh
cargo test --locked -p shiki-interpreter --test websocket durable_tls_pair
```
