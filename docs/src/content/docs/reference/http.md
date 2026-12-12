---
title: HTTP・ネットワーク
description: HTTP/1.1 のサーバーとクライアントを Shiki で動かし、扱えるレスポンス、TLS、WebSocket、DNS、TCP と権限の範囲を確認します。
---

## 対応範囲

標準インタプリタの組み込み API です。`import` は不要です。`async fn` で `await` を使い、[エフェクト](../effects/)に `Async` と `Network` を宣言します。待ち時間は既定で最長 10 秒です。

| 用途 | 利用できる操作 | 制限 |
| --- | --- | --- |
| HTTP クライアント | `Http.get`、`Https.get` で HTTP/1.1 GET | 任意のメソッド、ヘッダー、バイナリ本文、リダイレクト追跡、接続プールは未対応 |
| HTTP サーバー | `Http.serve_once` でループバックの GET または POST を 1 件処理 | 常駐・複数接続・キープアライブは未対応 |
| 応答の作成 | 純粋関数で本文を作成 | 成功時は 200、`text/plain; charset=utf-8` に固定。ステータスとヘッダーを指定する API は未対応 |
| ルーティング | メソッドとパスで分岐し、純粋関数を組み合わせる | ミドルウェアの登録機構やリクエストヘッダーの参照は未対応 |
| TLS | クライアントで証明書チェーンとホスト名を検証 | サーバー側の TLS 終端、クライアント証明書は未対応 |
| HTTP/2・HTTP/3 | 未対応 | HTTPS でも HTTP/1.1 を使用 |
| WebSocket | `WebSocket.exchange` で平文 `ws://` のテキストを 1 往復 | `wss://`、サーバー、継続的な送受信、バイナリメッセージは未対応 |
| WebRTC | 未対応 | メディア通信とデータチャネルの API はありません |

## サーバーとクライアントを動かす

### 1. 応答を作る

`server.shiki` に次のコードを保存します。ハンドラーは `fn(String, String, String) -> String` です。メソッド、クエリを含むパス、UTF-8 の本文を受け取ります。`assert` で、通信を始める前に本文をテストできます。

```shiki title="server.shiki"
fn respond(method: String, path: String, body: String) -> String {
  if method == "POST" && path == "/echo" { body }
  else { method + " " + path }
}

async fn main() effects { Async, Network, Console } {
  assert respond("GET", "/items?n=2", "") == "GET /items?n=2"
  assert respond("POST", "/echo", "式") == "式"
  println(await Http.serve_once("127.0.0.1:18081", respond))
}
```

```text title="実行結果"
Err(permission denied: Http.serve_once)
```

上の結果は待受を許可しなかった場合です。`server.json` に `{"listen":["127.0.0.1:18081"]}` を保存します。ポートは 0 以外を指定します。

### 2. GET を送る

`client.shiki` として保存します。接続先は数値の IP アドレスとポートの組で指定します。パスは `/` から始めます。

```shiki title="client.shiki"
async fn main() effects { Async, Network, Console } {
  println(await Http.get("127.0.0.1:18081", "/items?n=2"))
}
```

```text title="実行結果"
Err(permission denied: Http.get)
```

`client.json` に `{"network":["127.0.0.1:18081"]}` を保存します。サーバー用の `listen` と送信用の `network` は独立しています。

1 つ目の端末で次を実行します。

```sh
shiki run server.shiki --policy server.json
```

10 秒以内に別の端末で次を実行します。

```sh
shiki run client.shiki --policy client.json
```

クライアントに `Ok(GET /items?n=2)`、サーバーに `Ok(())` が表示されます。もう一度サーバーを起動して `curl -i --data 'hello' http://127.0.0.1:18081/echo` を実行すると、ステータス行、ヘッダーと本文を確認できます。

### 3. 失敗時の結果を見分ける

- `Http.get(address, path)` と `Https.get(name, address, path)` は `Result[String, String]` を返します。2xx のときは UTF-8 本文が `Ok` に入り、404 なら `Err(HTTP 404)` です。レスポンス全体を保存・再送するためのヘッダーや生の本文は取得できません。
- `Http.serve_once(address, handler)` は `Result[Unit, String]` を返します。入力と出力の本文は各 64 KiB までです。未対応のメソッドは 405、UTF-8 として読めない本文は 400、入力の上限超過は 413、出力の上限超過は 500 になります。これらは処理系が選ぶステータスです。関数から `"404"` を返しても 200 の本文にその文字列が入ります。
- `Rpc.call` と `Rpc.call_int` は [JSON-RPC 専用の POST](../../guide/async/) です。メソッド名と整数配列を渡し、応答の ID、形式と結果の型を検査します。

## TLS、DNS とソケット

| 呼び出し | `Ok` に入る値 | 必要な許可 |
| --- | --- | --- |
| `Https.get(name, address, path)` | 証明書を検証した相手からの本文 | `tls` の名前と接続先の組、`network` |
| `Dns.resolve(name, port)` | 許可された接続先だけの `Array[String]` | `dns`、`network` |
| `WebSocket.exchange(address, path, message)` | 最初のテキスト返信 | `network` |
| `Tcp.exchange(address, message)` | 送信側を閉じてから EOF まで読んだ文字列 | `network` |
| `Tcp.connect(address)` | `TcpStream` | `network` |
| `Tcp.read(stream, n)` | 最大 `n` バイトの `Array[Int]`。空なら EOF | 許可済みの接続 |
| `Tcp.write(stream, bytes)`、`Tcp.close(stream)` | `Unit` | 許可済みの接続 |

`Https.get` は許可したアドレスへ直接接続し、`name` を証明書と照合します。DNS を使う場合も、名前解決だけでは新しい接続先は許可されません。[独自 CA と接続先を指定する例](../../guide/concurrency/)を参照してください。
