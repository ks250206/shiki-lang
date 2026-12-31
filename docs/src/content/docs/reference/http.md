---
title: HTTP・ネットワーク
description: HTTP/1.1 と HTTP/2 のサーバーとクライアントを Shiki で動かし、扱えるレスポンス、TLS、WebSocket、DNS、TCP と権限の範囲を確認します。
---

## 対応範囲

[応答を作り、サーバーとクライアントを動かす](../../guide/http-server/)例から始められます。通信には標準インタプリタで `Async` と `Network` の[エフェクト](../effects/)を宣言して `await` を使います。大文字で始まる組み込み API には `import` は不要です。

| 用途 | 利用できる操作 | 制限 |
| --- | --- | --- |
| 応答・ルーティング・Cookie | `std.http` の Request・Response、`route`、`route_params`、`query` と `wrap`、非同期の `route_async`・`route_params_async`・`wrap_async`、純粋な `CookieJar`・`parse_http_date` | 完全一致と [パス変数](../../guide/http-server/)、順序付きクエリ。`CookieJar` は公開サフィックス一覧を持たないため発行ホスト限定。`route_params_async` は JavaScript では使えない |
| HTTP クライアント | `std.web` の `request`・`https`・`send`（1 往復・接続再利用）、および設定付きクライアント `client`・`fetch`・`client_request`・`client_https`（リダイレクト・gzip 自動展開・Cookie・明示的プロキシ） | 低水準 API は自動リダイレクトなし。設定付きクライアントは 4 機能すべて既定無効、毎ホップでポリシー照合、`HTTP_PROXY` 等の環境変数は読まない（[ADR 0384](https://github.com/ks250206/shiki-lang/blob/main/specification/0384-http-client-extensions.md)） |
| HTTP サーバー | `Http.listen`、`Https.listen`、`web.listen_with`、`web.listen_tls_with`、`web.configure_server`、`web.serve`、`web.serve_async`、`web.serve_concurrent`、`web.accept`、`web.respond`、`web.remote_addr`、`web.upgrade_websocket`、`Http.close`、`Http.shutdown`、`Http.drain`、[`web.serve_until_signal`](../../guide/system/) | 既定はループバック限定。[`http_clients`](../../guide/concurrency/) で接続元を指定可能。同一ポート WebSocket アップグレード・`remote_addr`・上限/タイムアウト設定に対応（[ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md)） |
| TLS・HTTP/2 | 証明書検証、TLS 終端、ALPN と多重化、`Http2.connect` | 証明書の自動更新とクライアント証明書は未対応 |
| [WebSocket](../../guide/websocket/) | ws・wss のクライアントとサーバー、HTTP サーバーからの同一ポートアップグレード、テキスト・バイナリの継続送受信 | `WebSocket.accept` は 1 接続ごと。複数接続や HTTP 共存は `web.upgrade_websocket` / `web.upgrade_stream_websocket` を使用 |
| [HTTP/3](../../guide/http3/) | 単発の QUIC クライアント `web.http3` | 試作。Cargo の `http3` と個別の UDP 許可が必要 |
| [WebRTC](../../guide/webrtc/) | DataChannel でテキストとバイナリを往復 | 試作。Cargo の `webrtc` が必要。ループバック限定、メディアは未対応 |

試作機能は標準配布の CLI に含まれません。リポジトリのルートで `cargo build --locked --release -p shiki-cli --features http3,webrtc` を実行すると、両方を有効にした CLI が `target/release` に生成されます。

## 並行処理と本文の上限

[並行サーバー](../../guide/http-server/)では `web.serve_concurrent(server, handler, options)` を使います。`web.ServeOptions` に省略可能な上限・タイムアウト設定が追加されたため、フィールドを省略する構造体リテラルには末尾の `..`（例: `web.ServeOptions { count: 0, limit: 4, .. }`）を付けてください（純粋な `http.Request` は変更なし）。`await Http.worker_limit(server)` で現在のタスクから起動できるグループの最大幅を取得できます。`await Http.while_open(server, task)` は指定した非同期呼び出しをサーバーの終了時に中止し、正常時は `Ok(戻り値)`、終了時や並列数超過時は `Err` を返します。いずれも `Async` と `Network` が必要です。

ポリシーの `body_limit`（1 バイト〜1 MiB）は `Http.listen`・`Https.listen` で起動したサーバーの送受信と、HTTP/1.1・2・3 クライアントの要求本文に適用されます。クライアントの応答本文は `receive_limit` で制限します。

## 単発の GET と待受

次の短い例は `Http.serve_once` と `Http.get` を使います。ステータス、ヘッダー、バイナリ本文の指定や接続再利用には [`std.web`](../../guide/http-server/) を使ってください。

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
Err("permission denied: Http.serve_once")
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
Err("permission denied: Http.get")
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
- `Rpc.call` と `Rpc.call_int` は [JSON-RPC 専用の POST](../../guide/async/) です。メソッド名と整数配列を渡し、応答の ID、形式と結果の型を検査します。`Rpc.call_json` は JSON に変換できるレコードや配列も受け取ります。

## ストリーミング

`std.web` の `send_stream`・`upload`・`listen_stream`・`respond_stream` などは、本文を `TcpStream` として少しずつ読み書きします。HTTP/1.1 と HTTP/2 の両方で使え、許可は `network`・`listen`・`tls`・`tls_listen` のままです。本文の合計は `stream_limit`、データが途切れてよい時間は `idle_timeout_ms` で決まります。使い方は[HTTP のストリーミングと SSE](../../guide/http-streaming/)を参照してください。

## TLS、DNS とソケット

| 呼び出し | `Ok` に入る値 | 必要な許可 |
| --- | --- | --- |
| `Https.get(name, address, path)` | 証明書を検証した相手からの本文 | `tls` の名前と接続先の組、`network` |
| `Smtp.send(name, address, from, recipients, message)` | DATA の終わりに対するサーバーの応答行。[std.email](../../guide/email/) から使う | `smtp` の名前と接続先の組、`network` |
| `Dns.resolve(name, port)` | 許可された接続先だけの `Array[String]` | `dns`、`network` |
| `WebSocket.exchange(address, path, message)` | 最初のテキスト返信 | `network` |
| `WebSocket.connect(address, path)` | `WebSocket` | `network` |
| `WebSocket.send(socket, data)`、`WebSocket.close(socket)` | `Unit` | 許可済みの接続 |
| `WebSocket.messages(socket)` | `WebSocketMessages` | 許可済みの接続 |
| `WebSocket.recv(socket)`、`WebSocket.next(messages)` | `Option[(String, Array[Int])]` | 許可済みの接続 |
| `Tcp.exchange(address, message)` | 送信側を閉じてから EOF まで読んだ文字列 | `network` |
| `Tcp.connect(address)` | `TcpStream` | `network` |
| `Tcp.send(stream, data)` | `Unit`。文字列またはバイト列を送信 | 許可済みの接続 |
| `Tcp.chunks(stream, n)` | `TcpChunks` | 許可済みの接続 |
| `Tcp.recv(stream, n)`、`Tcp.next(chunks)` | `Option[Array[Int]]`。最大 `n` バイト | 許可済みの接続 |
| `Tcp.recv_text(stream, n)` | `Option[String]`。最大 `n` バイトの UTF-8 | 許可済みの接続 |
| `Tcp.read(stream, n)` | 最大 `n` バイトの `Array[Int]`。空なら EOF | 許可済みの接続 |
| `Tcp.read_exact(stream, n)` | ちょうど `n` バイトの `Array[Int]`。先に終われば `Err` | 許可済みの接続 |
| `Tcp.write(stream, bytes)`、`Tcp.close(stream)` | `Unit` | 許可済みの接続 |
| `Tcp.listen(address)` | `TcpListener`。[TCP サーバー](../../guide/concurrency/#tcp-サーバーを作る) | `tcp_listen` |
| `Tcp.accept(listener)` | `TcpStream`。次の接続 | 許可済みの待ち受け |
| `Tcp.local_address(listener)`、`Tcp.close(listener)` | `String`、`Unit` | 許可済みの待ち受け |
| `Udp.bind(address)` | `UdpSocket` | `udp` の `bind` と完全に一致するアドレス |
| `Udp.send_to(socket, address, data)` | `Unit`。1 データグラム 65,507 バイトまで | そのソケットの `peers` |
| `Udp.recv_from(socket)`、`Udp.recv_from(socket, n)` | `(String, Array[Int])`。送信元とデータ | そのソケットの `peers` からのデータグラムだけを返す |
| `Udp.local_address(socket)`、`Udp.close(socket)` | `String`、`Unit` | 許可済みのソケット |

`TcpStream` は `Io.read`、`Io.read_until`、`Io.read_line`、`Io.write` でも読み書きできます（[入力の種類によらずに読み書きする](../../guide/files/)）。`read_until` と `read_line` が読み過ぎた分は、次の `Tcp.recv` などが先に返します。

UDP は TCP の `network` とは別に、待受アドレスごとに通信相手を許可します。相手は数値の `IP:port` で書き、ポート 0 は待受アドレスにだけ使えます（OS が選んだポートは `Udp.local_address` で得られます）。相手には未指定（`0.0.0.0`、`::`）・マルチキャスト・ブロードキャストのアドレスを指定できず、IPv6 のスコープ（`%2` など）は別の相手として区別します。一覧にない相手への送信は `Err("permission denied: Udp.send_to")` になり、一覧にない送信元からのデータグラムは捨てられます。`n` バイトを超えるデータグラムは切り詰めずに `Err("datagram exceeds N bytes")` を返します。`timeout_ms` や `Task.timeout` で受信を打ち切ってもソケットはそのまま使えます。

```json title="udp.json"
{"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9000"]}]}
```

`Https.get` は許可したアドレスへ直接接続し、`name` を証明書と照合します。DNS を使う場合も、名前解決だけでは新しい接続先は許可されません。[独自 CA と接続先を指定する例](../../guide/concurrency/)を参照してください。

## ホスト名で許可する HTTPS

公開 API の IP アドレスは予告なく変わります。`https_hosts` にホスト名を書き、宛先に `https://` とその名前を渡すと、アドレスを書かずに接続できます。`shiki run`、`--target native`、`--target wasip2` で同じ書き方を使えます。

```shiki title="status.shiki"
import std.http
import std.web

async fn main() effects { Async, Console, Network } {
  let reply = await web.request("https://example.com", http.get("/"))
  println(reply.map(fn(r: http.Response) { r.status }))
}
```

```json title="policy.json"
{"https_hosts": ["example.com"]}
```

```sh
shiki run status.shiki --policy policy.json
shiki policy check status.shiki --policy policy.json
```

- ASCII のホスト名と任意のポートを完全一致で照合します。ポートの既定値は 443 で、大文字と小文字は区別しません。ワイルドカード、IP アドレス、スキーム、パスを書くと `SHK-I005` になります。
- 名前解決、接続、その名前での証明書の検証は 1 回の操作で行います。プログラムはアドレスを見ることも差し替えることもできません。
- `Http.get`、`Http.post`、`Http.request`、`Http.connect` と、同じ宛先やクライアントを受け取る `std.web` の関数、`web.fetch` で使えます。`Https.*`、`web.https`、`Tcp.connect_tls`、WebSocket は従来どおり IP アドレスを指定し、`network` と `tls` で許可します。
- `web.fetch` はリダイレクトのたびに許可を調べます。途中のホスト名とポートも、それぞれ `https_hosts` に書いてください。HTTPS から HTTP への転送は拒否します。
- プロキシは使いません。環境変数のプロキシ設定も読みません。

インタプリタと Native では、名前が `127.0.0.1`、`10.0.0.5`、`169.254.169.254` のような内部のアドレスを指すと接続を拒否します。許可した名前から社内のネットワークに入られるのを防ぐためです。社内のサーバーに接続するときは、そのアドレスとポートも `network` に書きます。独自の認証局の証明書を使っている場合は、同じ名前とアドレスの `tls` を加え、`ca_der` に証明書を指定します。

```json
{
  "https_hosts": ["api.corp.example:8443"],
  "network": ["10.0.0.5:8443"]
}
```

WASI 0.2 では、名前解決と通信の制御をホストが担います。詳しい規則は [ADR 0472](https://github.com/ks250206/shiki-lang/blob/main/specification/0472-hostname-https-on-interpreter-and-native.md) にあります。

## WASI 0.2 の HTTP ハンドラー

[`--target wasip2` でビルドする例](../../guide/http-server/) の公開関数 `handle(req: http.Request)` は、後ろに `scheme: String, authority: String` を追加できます。値がない場合は空文字列です。戻り値は `http.Response` または `Result[http.Response, String]` で、`Err` は本文のない 500 になります。ヘッダー値は UTF-8 です。アダプターはホストのメモリ制限内で最大 16 MiB の入力を蓄え、応答のバイト配列をクライアントが受け取る速さに合わせてストリームに書き込みます。非同期のハンドラーは複数の通信を同時に進め、`Task.timeout` で時間を制限できます。この一括処理形式では、本文の送受信の制限時間をホストで設定します。

次の例ではポート 9000 で動く HTTP サーバーに、メソッド、クエリを含むパス、本文を転送します。元のヘッダーは転送しません。

```shiki title="relay.shiki"
import std.http

pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network } {
  let (status, headers, body) = await Http.request("127.0.0.1:9000", req.method, req.path, [], req.body)?
  Ok(http.Response { status: status, headers: [], body: body })
}
```

```json title="policy.json"
{"network":["127.0.0.1:9000"]}
```

```sh
shiki build relay.shiki --target wasip2 --policy policy.json -o relay.wasm
wasmtime serve -S common --addr 127.0.0.1:8080 relay.wasm
```

外部通信には `await` と `Async`・`Network` の宣言が必要です。`build --policy` と `run --policy` は許可した送信先をゲストに埋め込みます。変更後は再ビルドしてください。指定しなければすべて拒否し、操作名に応じて `Err("permission denied: Http.request")` などを返します。

- `Http.get(address, path)` は UTF-8 テキスト、`Http.request(address, method, path, headers, body)` と `Http.post(address, path, headers, body)` はステータス、ヘッダーの組、本文のバイト列を返します。リダイレクトは追いません。平文 HTTP にはホストとポート、HTTPS には `https://` から始まる宛先を渡します。HTTP 専用の `{"http":["api.example.org:80"]}` はホスト名とポートを完全一致で許可し、ホスト側の名前解決を信頼します。
- `Tcp.exchange(address, text)` は最大 64 KiB を送って送信側を閉じ、EOF まで読みます。TCP と HTTP には `network` で数値の IP とポートを指定できます。`Dns.resolve(name, port)` はさらに `dns` に `"localhost"` などの名前が必要で、`network` にある宛先だけを返します。
- `Udp.bind(address)`、`Udp.send_to(socket, peer, bytes)`、`Udp.recv_from(socket)`、`Udp.close(socket)` には `{"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9001"]}]}` のように別の権限を与えます。ポート 0 は空きポートを選びます。インスタンスごとに同時に使えるソケットは 1 個です。許可していない相手からの受信は破棄します。

ソケットは HTTP プロキシの標準インターフェースに含まれません。信頼できる成果物でソケットと DNS を使う場合は `wasmtime serve -S common,inherit-network,allow-ip-name-lookup` で有効にします。コマンドの場合は [ターゲットの対応範囲](../targets/) を参照してください。

### 外向きの TCP と HTTPS

コマンドとソケット対応のハンドラーでは、`Tcp.connect("127.0.0.1:9000")` の接続を保ったまま読み書きできます。`network` で数値 IP とポートの組を許可してください。1 回の書き込みは最大 64 KiB で、送信側は開いたままです。読み取りとチャンクの反復は同じ位置を共有します。`Tcp.close` はすべての別名を閉じ、繰り返し呼べます。`max_connections` の既定値はインスタンスごとに 32 です。ゲストの待ち受け、TLS ソケット、WebSocket は対象外です。Preview 1 では通信の呼び出し位置で `SHK-B001` になります。

次のポリシーはローカルの TCP サービスと外部の HTTP・HTTPS API を許可します。

```json
{
  "network": ["127.0.0.1:9000"],
  "http": ["api.example.org:80"],
  "https_hosts": ["api.example.org", "api.example.org:8443"],
  "stream_limit": 67108864,
  "idle_timeout_ms": 30000
}
```

`Http.get` や `Http.request` には `https://api.example.org` とパスを別々に渡します。`https_hosts` には ASCII のホスト名と任意のポートだけを書きます。英字の大小を区別せず完全一致で照合し、ポートの既定値は 443 です。スキーム、パス、IP アドレス、ワイルドカードは指定できません。HTTPS を許可するのはこの権限だけです。DNS 解決、外部への通信制御と TLS 証明書の検証はホストが担います。IP を固定する `web.https` や `web.https_stream` は `SHK-B001` になります。

`Http.connect` は仮想クライアントを作ります。`web.send` のたびにホストに送信を依頼し、ソケットの再利用は保証しません。使用後は `Http.disconnect` で解放します。Cookie、gzip、リダイレクトには `web.fetch` を使います。転送回数の既定値は 0 です。`max_redirects` を 1〜20 にすると、スキーム、ホスト名、実効ポートがすべて同じ場合に限り、毎回権限を再確認して転送します。HTTP プロキシと HTTPS から HTTP への転送は拒否します。

### 本文のストリーミングとサーバー送信イベント

一括処理の上限 16 MiB を超える本文には `web.request_stream` や `web.send_stream` を使い、`Io.read` で順に読みます。アップロードは `web.start_upload` で開始し、1 回最大 64 KiB ずつ書き込み、`web.finish_upload` で応答を受け取ります。途中で終了しても解放できるように `web.abort_stream` を `defer` に登録します。`stream_limit` は送受信それぞれ既定 64 MiB、最大 1 GiB です。通信が進まないときの制限時間は `idle_timeout_ms`（既定 30 秒）、応答ヘッダーの待ち時間は `timeout_ms`（既定 10 秒）で設定します。

ストリーミング用のプロキシは `pub async fn handle(req: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network }` を公開します。`req.body` を読み、`web.respond_stream` で応答ヘッダーを 1 回だけ送り、`Io.close` で書き込みを完了します。SSE は `web.event_source` と `web.next_event` で EOF を待たずにイベントを読み、`web.respond_events` と `web.send_event` で配信できます。
