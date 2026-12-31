---
title: HTTP の応答、サーバーとクライアント
description: 純粋な関数でルーティングとミドルウェアをテストし、同じ関数を HTTP/1.1 と HTTP/2 で使います。
---

## 通信せずに応答を確かめる

`std.http` の `Request` と `Response` は普通の値です。次の `app` は `GET /items` にだけ 200 を返します。`route` はメソッドと最初の `?` より前のパスを完全一致で比較し、ハンドラーにはクエリを含む元のパスを渡します。`wrap` に渡すミドルウェアは、次のハンドラーを呼ぶ前に要求を調べたり、呼ばずに応答を返したり、応答に共通ヘッダーを追加したりできます。

[Playground で通信なしでテストする](../../playground/?example=http)

```shiki title="examples/http.shiki"
import std.http
import std.bytes

fn missing(_req: http.Request) -> http.Response {
  http.json(404, "{\"error\":\"missing\"}").unwrap_or(http.empty(500))
}

fn ok(req: http.Request) -> http.Response {
  http.text(200, req.path).unwrap_or(http.empty(500))
}

fn stamp(req: http.Request, next: fn(http.Request) -> http.Response) -> http.Response {
  http.with_header(next(req), "x-example", "shiki")
}

fn app(req: http.Request) -> http.Response {
  let route = http.route("GET", "/items", ok, missing)
  let handler = http.wrap(route, stamp)
  handler(req)
}

fn main() effects { Console } {
  let reply = app(http.request("GET", "/items?n=2"))
  assert reply.status == 200
  assert http.header_values(reply.headers, "X-Example") == ["shiki"]
  let error = app(http.request("GET", "/absent"))
  println(error.status)
  println(bytes.from_utf8(error.body))
}
```

```text title="実行結果"
404
Ok("{\"error\":\"missing\"}")
```

`http.json` は JSON 文字列に Content-Type を付けます。値の変換は `std.serde`（`serde.parse_json`・`val.to_json()`）や `Json` で行います。同じ名前のヘッダーは `Array[(String, String)]` に繰り返し追加でき、`reply.header("x-example")` や `reply.header_values("X-Example")` で大文字・小文字を区別せず取得できます。新しいコードでは `req.with_header(...)` や `reply.with_header(...).with_cors_options(http.cors_options("https://example.com"))?` のメソッド形式を推奨します。本文は `Array[Int]` です。画像などのバイナリもそのまま渡せます。

ステータスコードには数値の代わりに `http.StatusCode` enum（`http.StatusOk`、`http.StatusCreated`、`http.StatusNoContent`、`http.StatusNotFound`、`http.StatusInternalServerError` など全 61 種の標準コードと `http.StatusCustom(Int)`）も使えます。`http.StatusOk.text("hello")?`、`http.StatusNotFound.empty()`、`http.StatusSeeOther.redirect("/notes")?` のように応答を組み立てたり、`reply.status_code()?` を `match` で分岐したりできます。

## WASI 0.2 でハンドラーを公開する

Wasmtime 51 で待ち受ける場合、公開関数 `handle` を定義し、`main` は書きません。ホストが接続を受け付けるので、ゲストで `Http.listen` を呼ぶ必要はありません。配布版の CLI だけでビルドできます。

```shiki title="handler.shiki"
import std.http

pub fn handle(req: http.Request) -> http.Response {
  if req.method == "POST" && req.path == "/echo" {
    return http.Response { status: 201, headers: [("x-mode", "echo")], body: req.body }
  }
  http.empty(404)
}
```

```sh
shiki build handler.shiki --target wasip2 -o handler.wasm
wasmtime serve -S cli=n --addr 127.0.0.1:8080 handler.wasm
```

別の端末で `curl -i --data-binary '雪' http://127.0.0.1:8080/echo` を実行すると、ステータス 201、ヘッダー `x-mode: echo`、本文 `雪` が返ります。`req.path` はクエリを含むので、この例では `/echo?x=1` は 404 になります。外部サービスへの転送には [HTTP・ネットワークの権限](../../reference/http/) を設定します。

## 同じ関数でサーバーを動かす

標準インタプリタで `std.web` を使います。通信する関数には `effects { Async, Network }` とポリシーによる許可が必要です。リポジトリのルートで[サーバー](https://github.com/ks250206/shiki-lang/blob/main/examples/web/server.shiki)を起動します。

```sh
shiki run examples/web/server.shiki --policy examples/web/server.json
```

別の端末から[クライアント](https://github.com/ks250206/shiki-lang/blob/main/examples/web/client.shiki)を実行します。`Http.connect` で開いた接続を `web.send` で 2 回使い、`Http.disconnect` で閉じます。

```sh
shiki run examples/web/client.shiki --policy examples/web/client.json
```

```text title="クライアントの出力"
200
["shiki"]
/items?n=2
404
{"error":"missing"}
```

- `await web.serve(server, app, 2)` は 2 件処理すると戻ります。第 3 引数を `0` にすると待受を継続します。ハンドラーは順に実行されます。送信できない応答は 500 に置き換え、待受を止めません。
- 要求ごとに非同期の処理を挟むときは `await web.accept(server)` を繰り返します。1 秒間要求がなければ `Ok(None)`、`Ok(Some(item))` なら `item.request` を読み、10 秒以内に `await web.respond(item, reply)` で一度だけ応答します。終了時は `await Http.close(server)` が新規接続の受付を止め、進行中の接続を最大 2 秒待ちます。
- Ctrl-C や SIGTERM を受けて処理中の要求を返し終えてから止めるには、`web.serve_until_signal` か `Http.shutdown` を使います（[OS の情報・一時ファイル・シグナル](../system/#http-サーバーを段階的に止める)）。
- 単発の送信には `await web.request(address, req)` または `await web.https(name, address, req)` が使えます。受信できた 404 や 500 も `Ok` の中の `status` で区別します。接続や変換の失敗は `Err` です。
- リダイレクト追従、gzip 自動展開、Cookie ジャー、明示的 HTTP プロキシが必要な場合は、下の[設定付き HTTP クライアント](#設定付き-http-クライアント)を使ってください。

## 設定付き HTTP クライアント

`web.request`・`web.https`・`web.send` は 1 往復の低水準 API のまま維持されます。リダイレクト追従・gzip 自動展開・メモリ内 Cookie ジャー・明示的 HTTP プロキシを使うには、`web.ClientOptions` で必要な機能だけを個別に有効にして `web.client` を作ります（いずれも既定は無効です。仕様詳細は [ADR 0384](https://github.com/ks250206/shiki-lang/blob/main/specification/0384-http-client-extensions.md)）。

```shiki
import std.bytes
import std.http
import std.web

async fn fetch_example() -> Result[String, String] effects { Async, Clock, Network } {
  let c = web.client(web.ClientOptions {
    max_redirects: 5,
    auto_decompress: true,
    max_response_bytes: 65536,
    use_cookies: true,
    proxy: None,
  })?
  let first = await web.fetch(c, "https://localhost:8443/login", http.post("/").with_text_body("u=a")?)?
  let second = await web.fetch(first.client, "https://localhost:8443/me", http.get("/"))?
  bytes.from_utf8(second.response.body)
}
```

- **呼び出し方**: URL 文字列を渡す `web.fetch(client, url, req)`、数値アドレス指定の `web.client_request(client, address, req)`、TLS 名と数値アドレスを分けて指定する `web.client_https(client, name, address, req)` があります。システム時刻に依存せず `Clock` エフェクトも使わない `*_at(..., now_ms)` 変種も用意しています。
- **リダイレクト（`max_redirects`: 既定 `0`、上限 `20`）**: `301`・`302`・`303`・`307`・`308` を追従します。`301`・`302` は `POST` を `GET` に切り替え本文を破棄し、`303` は `GET`・`HEAD` 以外を `GET` に切り替えます。`307`・`308` はメソッドと本文をそのまま保ちます。すべてのホップをポリシー（[`https_hosts`](../../reference/http/#ホスト名で許可する-https)、または `network`・`tls`・`dns`）で毎回検証し、HTTPS から HTTP へのダウングレード、別スキーム、循環、回数超過は `Err` にします。別オリジンへの移動時は `Authorization`・`Proxy-Authorization`・`Cookie`・`Host` を自動で除去します。
- **自動展開（`auto_decompress`: 既定 `false`）**: `Accept-Encoding: gzip` を付与し、`Content-Encoding: gzip`（または `x-gzip`）の応答本文を `max_response_bytes`（既定 64 KiB、上限 512 KiB）を上限として展開します。上限は展開後のサイズに適用されるため、小さな圧縮データから大きな出力を作る応答も上限で停止します。
- **Cookie ジャー（`use_cookies`: 既定 `false`、`http.CookieJar`）**: `Set-Cookie` の `Domain`・`Path`・`Secure`・`Max-Age`・`Expires` を解釈し、応答の `FetchResult.client` に更新後のジャーを返します。公開サフィックス一覧を持たないため、`Domain` は発行元ホストと完全一致する場合のみ受理します。`http.CookieJar` は純粋な値型なので、ネットワークなしで単体テストできます。
- **HTTP プロキシ（`proxy`: 既定 `None`）**: `Some("http://127.0.0.1:8888")` のように明示的に指定した場合のみ使用し、`HTTP_PROXY` や `HTTPS_PROXY` などの環境変数は一切読みません。プロキシ宛先に加えて、ターゲット宛先（初期要求と各リダイレクト先）も毎回ポリシー（`dns`・`network`）で検証します（数値 IP ターゲットと `https://` ターゲットはプロキシ経由では拒否します）。

## TLS を終端して HTTP/2 で接続する

サーバー側で `Http.listen` を `Https.listen("127.0.0.1:8443")` に替え、次のようにポリシーを指定します。証明書と PKCS#8 秘密鍵はポリシーファイルからの相対パスで、それぞれ DER 形式です。中間証明書が必要なら `intermediates` にリーフに近い順でパスを指定します。鍵はホストが起動時に読み込みます。

```json
{
  "listen": ["127.0.0.1:8443"],
  "tls_listen": [{
    "address": "127.0.0.1:8443",
    "certificate": "server.der",
    "key": "server.pk8",
    "intermediates": []
  }]
}
```

クライアント側は [`network` と `tls` を設定](../concurrency/)し、証明書の名前と接続先を指定します。`Https.connect(name, address)` は ALPN で HTTP/2 または HTTP/1.1 を選びます。`Http2.connect(name, address)` は HTTP/2 で接続できる場合だけ成功します。同じ HTTP/2 接続で複数の `web.send` を並行して実行できます。

## 送受信の範囲

- GET、HEAD、POST、PUT、PATCH、DELETE、OPTIONS を扱います。クライアントのパスは `/` から始め、フラグメントを含めません。`web.request`・`web.https`・`web.send` はリダイレクトを自動で追いません（リダイレクト追従・自動展開・Cookie・プロキシには `web.client` と `web.fetch` を使います）。
- ステータスは 200〜599 です。204、205、304 の本文は空にします。ヘッダーは UTF-8 で 100 個まで、ヘッダー全体は 64 KiB までです。本文の上限はポリシーの `body_limit`（1 バイト〜1 MiB）で決まり、サーバーの受信と送信、クライアントの送信に使います。指定しない場合、サーバーの受信本文は `receive_limit`（既定 64 KiB）、送信本文は 64 KiB です。上限を超える要求は 413、送信できない大きさの応答は 500 になります。Host や Content-Length など、接続と転送に関わるヘッダーは処理系が設定します。
- `listen` だけを指定した場合の待受はループバックに限ります。ほかの端末から接続するには [`http_clients` で接続元の範囲を指定](../concurrency/)します。既定の上限はサーバーあたり同時 32 接続、HTTP/2 は 1 接続あたり 16 ストリーム、並行ハンドラー 32 件、応答タイムアウト 10 秒です。これらはポリシーと `web.ServeOptions` で調整できます（下の[接続上限・タイムアウト・接続元 IP と WebSocket アップグレード](#接続上限タイムアウト接続元-ip-と-websocket-アップグレード)）。

- 大きな本文や、少しずつ届くイベントには[ストリーミング](../http-streaming/)を使います。本文をメモリにまとめないので、1 MiB を超えるファイルも送受信できます。

同じサーバーは `shiki build --target native --pipeline core` で[単体の実行ファイル](../build/)にもなります。

[通信 API の対応表](../../reference/http/)・[WebSocket](../websocket/)

## ハンドラーの中でファイルを読む

`web.serve_async` は `async fn` か[非同期クロージャー](#ハンドラーに状態を渡す)を受け取ります。要求ごとにファイルを読み、最新の内容を返す例です。次のコードを `message.shiki` に保存します。

```shiki title="message.shiki"
import std.http
import std.web

async fn message(req: http.Request) -> Result[http.Response, String] effects { Async, FileSystem } {
  if req.method != "GET" || req.path != "/message" {
    return Ok(http.empty(404))
  }
  let body = await Fs.read_text("message.txt")?
  http.text(200, body)
}

async fn serve() -> Result[Unit, String] effects { Async, Network, FileSystem } {
  let server = await Http.listen("127.0.0.1:8080")?
  defer { let closed = await Http.close(server) }
  await web.serve_async(server, message, 1)
}

async fn main() effects { Async, Console, Network, FileSystem } {
  println(await serve())
}
```

`message` の戻り値は `Result[http.Response, String]` です。`web.serve_async` を呼び出す側にもハンドラーの効果が必要です。この例では待受用の `Network` に加え、読み取り用の `FileSystem` を宣言します。実行時には両方を個別に許可します。

```json title="message.json"
{"listen":["127.0.0.1:8080"], "files":{"root":"content","allow":["read"]}}
```

```sh
mkdir -p content
printf 'hello\n' > content/message.txt
shiki run message.shiki --policy message.json
```

別の端末から `curl http://127.0.0.1:8080/message` で読み取ると `hello` が返り、サーバーは 1 件の処理を終えて終了します。件数に `0` を指定すると待受を続けます。負の件数は受信前に拒否します。

ハンドラーが `Err` を返した場合は、クライアントには本文が空の HTTP 500 を返し、待受を続けます。エラーの詳細を要求元に送りません。不正なステータスや、204 なのに本文があるなど送信できない応答も、500 に置き換えて待受を続けます。第 3 引数に件数を指定した場合は、その件数を処理し終えたときに最初のエラーを `Err` で返します。`0` を指定すると、失敗があってもサーバーを閉じるまで待受を続けます。

## 複数の要求を同時に処理する

`web.serve_async` は要求を 1 件ずつ処理するので、時間のかかる要求があると後から来た要求も待たされます。`web.serve_concurrent` は最大 `limit` 個のハンドラーを同時に実行します。

```shiki
import std.http
import std.web

async fn slow(req: http.Request) -> Result[http.Response, String] effects { Async, Clock } {
  if req.path == "/slow" { await Task.sleep(2000)? }
  http.text(200, "done " + req.path)
}

async fn serve() -> Result[Unit, String] effects { Async, Network, Clock } {
  let server = await Http.listen("127.0.0.1:8080")?
  let options = web.ServeOptions { count: 0, limit: 4, .. }
  await web.serve_concurrent(server, slow, options)
}
```

`/slow` の処理中に `curl http://127.0.0.1:8080/fast` を送ると、すぐに `done /fast` が返ります。

- `web.serve_options()` は既定値（`count` 0、`limit` 8、`max_connections`/`max_h2_streams`/`response_timeout_ms` は `None`）を返します。`limit` は 1〜ポリシーの `http_max_handlers`（既定 32）、`count` は 0 以上です。範囲外や上限超過は受信前に `Err` を返します。
- 外側の `Task.join` や `Task.select` が使うワーカーも合計 32 個の上限に含まれます。外側が 2 並列なら、`limit` が 32 でもサーバー側は最大 16 並列です。ハンドラー内でさらにタスクを並行実行する場合は、その分も見込んで `limit` を小さくしてください。ワーカーの上限を超えると `serve_concurrent` は `Err` を返します。
- 別のタスクで `Http.close(server)` を実行すると、待受中のタスクと処理中のハンドラーの両方が中止され、`serve_concurrent` は `Err("HTTP server closed")` を返します。
- 空いたハンドラーが次の要求を受け取ります。失敗の扱いは `serve_async` と同じで、500 を返して待受を続け、件数を指定した場合は最初のエラーを返します。
- ハンドラーは同時に動くので、共有する状態は `Mutex`・`Atomic`・`Channel`・イベントストアで扱います。ハンドラーへの渡し方は次の節で説明します。

## ハンドラーに状態を渡す

設定の値やカウンターをハンドラーで使うときは、ハンドラーを[非同期クロージャー](../concurrency/#値を取り込む非同期の関数)で書きます。クロージャーは作った時点の値を取り込み、`Atomic`・`Mutex`・`Channel` はハンドルを取り込むので、同時に動くハンドラーが同じ状態を共有します。

```shiki
import std.http
import std.web

struct Config {
  greeting: String,
}

async fn serve(config: Config) -> Result[Unit, String] effects { Async, Network } {
  let hits = (await Atomic.new(0))?
  let seen: Mutex[Array[String]] = (await Mutex.new([]))?
  let handler = async fn(req: http.Request) -> Result[http.Response, String] effects { Async } {
    let count = (await Atomic.fetch_add(hits, 1))? + 1
    (await Mutex.with(seen, fn(paths: Array[String]) { (paths.push(req.path), ()) }))?
    http.text(200, config.greeting + " #" + count.to_string())
  }
  let server = (await Http.listen("127.0.0.1:8080"))?
  await web.serve_concurrent(server, handler, web.ServeOptions { count: 0, limit: 4, .. })
}
```

- 取り込む値はタスク間で移動できる [`Send`](../transfer/) の型に限ります。`Cell` や同期の関数は取り込めず、`SHK-T007` になります。
- クロージャーの中で使う効果は、`effects { Async, ... }` に書きます。`serve` の側にも同じ効果が必要です。
- 取り込みは作った時点の値の複製なので、後から `config` を書き換えてもハンドラーには反映されません。変わる値は `Atomic` や `Mutex` に入れます。

## 非同期のルートとミドルウェア

`http.route_async(req, method, path, handle, fallback)` は、`route` と同じ照合で `await handle(req)` か `await fallback(req)` を返します。`http.route_params_async(req, method, pattern, handle, fallback)` はパス変数を渡します。`http.wrap_async(req, before, handle, after)` は、`before` が `Ok(req)` なら `handle` の応答を、`Err(res)` ならその応答を `after` に渡します。何もしない `before` と `after` は `http.proceed` と `http.unchanged` です。

```shiki
import std.http

struct Config {
  prefix: String,
  token: String,
}

async fn list(req: http.Request) -> Result[http.Response, String] effects { Async, Console } {
  println("list " + req.path)
  http.text(200, "notes")
}

async fn missing(req: http.Request) -> Result[http.Response, String] effects { Async } {
  Ok(http.empty(404))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let config = Config { prefix: "/api", token: "secret" }
  let app = async fn(req: http.Request) -> Result[http.Response, String] effects { Async, Console } {
    await http.route_async(req, "GET", config.prefix + "/notes", list, missing)
  }
  let auth = async fn(req: http.Request) -> Result[http.Request, http.Response] effects { Async } {
    match req.header("authorization") {
      Some(value) if value == "Bearer " + config.token => Ok(req.with_header("x-user", "admin")),
      _ => Err(http.empty(401)),
    }
  }
  let stamp = async fn(req: http.Request, res: http.Response) -> http.Response effects { Async } {
    res.with_header("x-user", req.header("x-user").unwrap_or("none"))
  }
  let signed = fn(path: String) -> http.Request { http.get(path).with_header("authorization", "Bearer secret") }
  for req in [signed("/api/notes?page=2"), signed("/api/other"), http.get("/api/notes")] {
    let res = (await http.wrap_async(req, auth, app, stamp))?
    println((res.status, res.header("x-user")))
  }
  Ok(())
}
```

```text title="実行結果"
list /api/notes?page=2
(200, Some("admin"))
(404, Some("admin"))
(401, Some("none"))
```

- ルーターは `route_async` を呼ぶ `async fn` かクロージャーとして書き、`fallback` に次のルートを渡してつなぎます。同期の `route` と違い、ハンドラーを返すのではなく要求を受け取ります。
- `after` は `before` が返した応答にも適用されます。`handle` が `Err` を返した場合はそのまま `Err` を返します。
- そのまま `web.serve_async(server, app, 0)` や `web.serve_concurrent` に渡せます。
- `route_async`・`wrap_async` はインタープリター、ネイティブ、WASI、JavaScript で同じ結果になります。`route_params_async` は `route_params` と同じく JavaScript では使えません（[ADR 0201](https://github.com/ks250206/shiki-lang/blob/main/specification/0201-async-routes-and-handler-state.md)）。

## パス変数とクエリを受け取る

`http.route_params("GET", "/items/{id}", handle, fallback)` は、第 2 引数に `Array[(String, String)]` を取る関数 `handle` にパス変数を渡します。メソッドやパスが一致しなければ `fallback`、不正なエンコードなら 400 を返します。`http.path_params(pattern, req)?` でも同じ照合ができ、一致しない場合は `None` です。従来の `http.route` は完全一致のままです。

`/items/A+B?tag=a+b&tag=c%2Bd` の変数は `[("id", "A+B")]`、`http.query(req)?` の結果は `[("tag", "a b"), ("tag", "c+d")]` です。区切ってから UTF-8 を復号するので、重複や空の値も残ります。リクエスト先は 8,192 バイト、変数とクエリの組はそれぞれ最大 256 件です。

## 接続上限・タイムアウト・接続元 IP と WebSocket アップグレード

[ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md) により、インタプリタと Native Core（`--pipeline core`）の双方で次の 4 つの拡張を利用できます。

### 接続元 IP アドレス（`remote_addr`）

`web.accept` が返す `web.Incoming` と、`web.accept_stream` / `web.serve_stream` が渡す `web.StreamIncoming` は、`remote_addr: String`（例: `"127.0.0.1:54321"`、`"[::1]:54321"`）を持ちます。`Http.accept` を直接使う場合は `await web.remote_addr(exchange)?` でも取得できます。純粋な `http.Request` の構造体定義は変わらないため、既存の単体テストや純粋ハンドラーを壊しません。

### 同一ポートでの WebSocket アップグレード

`Http.listen` / `Https.listen`（および `web.listen_stream` / `web.listen_stream_tls`）で待ち受けるサーバー上で、通常の HTTP ルートと WebSocket ルートを同じポートで共存できます。

```shiki
import std.http
import std.web

async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  if item.path == "/ws" && item.is_websocket_upgrade() {
    let ws = (await web.upgrade_stream_websocket(item))?
    while let Some(msg) = (await WebSocket.recv_text(ws))? {
      (await WebSocket.send_text(ws, "echo:" + msg))?
    }
    return await WebSocket.close(ws)
  }
  await web.respond_whole(item, http.text(200, "peer=" + item.remote_addr)?)
}
```

- `web.Incoming` には `web.upgrade_websocket(item)` / `web.upgrade_websocket_with_headers(item, headers)`、`web.StreamIncoming` には `web.upgrade_stream_websocket(item)` / `web.upgrade_stream_websocket_with_headers(item, headers)` を使います。
- RFC 6455 に従い、HTTP/1.1・`GET`・本文なし・`Upgrade: websocket`・`Connection: Upgrade`・`Sec-WebSocket-Version: 13`・16 バイト Base64 の `Sec-WebSocket-Key` を検証し、`101 Switching Protocols` と `Sec-WebSocket-Accept` を返して標準の `WebSocket` ハンドルを返します。
- HTTP/2 接続上の要求に対するアップグレードは `"WebSocket upgrade requires HTTP/1.1"` で安全に拒否され、接続自体は壊れません。`Upgrade: h2c` など WebSocket 以外のアップグレードは従来通り 405 で拒否します。
- 検証に失敗した場合、交換（`HttpExchange`）は未応答のまま残るため、ハンドラーから 400 や 426 を返すことができます。

### 同時接続数・HTTP/2 ストリーム数・並行ハンドラー数・応答タイムアウトの設定

`policy.json` で上限を設定し、`web.ServeOptions`（または `web.configure_server` / `web.listen_with` / `web.listen_tls_with`）でサーバーごとの値を指定します。

| ポリシーキー | 既定値 | 許容範囲 | `web.ServeOptions` フィールド |
| --- | --- | --- | --- |
| `http_max_connections` | `32` | `1..=1024` | `max_connections: Option[Int]`（`None` でポリシー値） |
| `http_max_h2_streams` | `16` | `1..=256` | `max_h2_streams: Option[Int]`（`None` でポリシー値） |
| `http_max_handlers` | `32` | `1..=256` | `limit: Int`（既定 `8`、`1..=http_max_handlers`） |
| `http_response_timeout_ms` | `timeout_ms`（既定 `10000`） | `1..=600000` | `response_timeout_ms: Option[Int]`（`None` でポリシー値） |

0 や負数、ポリシー上限を超える指定は暗黙の切り詰めを行わず `Err` で拒否（fail-closed）します。`web.listen_with` / `web.listen_tls_with` は待受開始前に設定を適用するため、最初の接続から上限が有効です。また、`response_timeout_ms` は `accept` / `accept_stream` でハンドラーへ渡された時点から `respond` までを計測します。

> **移行メモ（`web.ServeOptions` 構造体リテラル）**: Shiki の既定値付き構造体リテラルは、省略するフィールドがある場合に末尾の `..` が必要です。従来の 2 フィールド表記（`web.ServeOptions { count: 0, limit: 4 }`）は `web.ServeOptions { count: 0, limit: 4, .. }`（または `web.ServeOptions { limit: 4, ..web.serve_options() }`）のように `..` を付けてください。純粋な `http.Request` 構造体は変更されていないため移行は不要です。

```shiki
import std.web

async fn open() -> Result[HttpServer, String] effects { Async, Network } {
  let options = web.ServeOptions {
    count: 0,
    limit: 16,
    max_connections: Some(64),
    max_h2_streams: Some(32),
    response_timeout_ms: Some(30000),
  }
  await web.listen_with("127.0.0.1:8080", options)
}
```
