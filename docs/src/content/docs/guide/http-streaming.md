---
title: HTTP のストリーミングと SSE
description: 大きな本文を少しずつ送受信し、サーバー送信イベント（SSE）を届いた順に処理します。
---

`web.send` や `web.serve_async` は、本文全体を `Array[Int]` にまとめてから渡します。次のような場合は、本文を少しずつ読み書きするストリーミングを使います。

- 1 MiB を超えるファイルを送受信する
- 応答が終わる前に、届いた部分から処理する
- サーバー送信イベント（SSE）で進捗や通知を送る

HTTP/1.1 と HTTP/2 で同じ関数を使えます。動作するのは標準インタプリタと、`shiki build --target native --pipeline core` で作る実行ファイルです。

## サーバー

`web.listen_stream` は、ヘッダーが届いた時点で要求を渡すサーバーを開きます。ハンドラーは `web.StreamIncoming` を受け取り、`item.body` から本文を読み、自分で応答します。

```shiki title="server.shiki"
import std.http
import std.io
import std.web

async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Clock, FileSystem, Network } {
  match item.path {
    "/big.bin" => {
      let source = await Fs.open_reader("public/big.bin")?
      let headers = [("content-type", "application/octet-stream")]
      let out = await web.respond_stream(item, 200, headers, web.stream_options())?
      (await io.copy(source, out, 67108864))?
      await Io.close(out)
    },
    "/size" => {
      let mut size = 0
      while let Some(chunk) = await Io.read(item.body, 65536)? { size += chunk.len() }
      await web.respond_whole(item, http.text(200, size.to_string())?)
    },
    "/ticks" => {
      let out = await web.respond_events(item, web.stream_options())?
      for i in 1..=3 {
        await web.send_event(out, http.ServerEvent { event: "tick", data: i.to_string(), .. })?
        (await Task.sleep(500))?
      }
      await Io.close(out)
    },
    _ => await web.respond_whole(item, http.empty(404)),
  }
}

async fn serve() -> Result[Unit, String] effects { Async, Clock, FileSystem, Network } {
  let server = await web.listen_stream("127.0.0.1:8080", web.stream_options())?
  await web.serve_stream(server, handle, web.serve_options())
}

async fn main() effects { Async, Clock, Console, FileSystem, Network } {
  println(await serve())
}
```

```json title="server.json"
{
  "listen": ["127.0.0.1:8080"],
  "clock": true,
  "files": {"root": ".", "allow": ["read"]},
  "file_limit": 67108864
}
```

- `web.respond_stream` はステータスとヘッダーをすぐに送り、本文の書き込み先を返します。`Io.write`、`Io.flush`、`io.copy` で書き込みます。応答は `Io.close` を呼んだときだけ完了します。
- 本文を分けて送る必要がなければ `web.respond_whole`、要求の本文をまとめて受け取るなら `web.read_request(item, limit)` を使います。
- `web.serve_stream` は `web.serve_concurrent` と同じく、最大 `limit` 個のハンドラーを同時に実行します。シグナルを受けて止めるには `web.serve_stream_until_signal` を使います。送信中の応答は、最後のバイトを送り終えるまで `grace_ms` の範囲で待ちます。
- TLS と HTTP/2 で待ち受けるには `web.listen_stream_tls` を使います。証明書は[通常のサーバー](../http-server/#tls-を終端して-http2-で接続する)と同じく `tls_listen` で指定します。

## クライアント

`web.send_stream` はステータスとヘッダーが届いた時点で戻ります。`reply.body` は `TcpStream` 型で、`Io.read` や `Io.read_line` で読めます。`io.copy` など、[`Reader` を受け取る関数](../files/)にそのまま渡せます。

```shiki title="client.shiki"
import std.http
import std.io
import std.web

async fn fetch() -> Result[Unit, String] effects { Async, Console, FileSystem, Network } {
  let client = await Http.connect("127.0.0.1:8080")?

  // The body goes to a file while it arrives.
  let reply = await web.send_stream(client, http.get("/big.bin"), web.stream_options())?
  println((reply.status, reply.header("content-type")))
  let file = await Fs.create_writer("copy.bin")?
  println(await io.copy(reply.body, file, 67108864)?)
  (await Io.close(file))?

  // A file is the body of a request.
  let source = await Fs.open_reader("copy.bin")?
  let sent = await web.upload(client, "POST", "/size", [], source, web.stream_options())?
  println(await Io.read_line(sent.body)?)

  // Each event is printed when it arrives.
  let ticks = await web.send_stream(client, http.get("/ticks"), web.stream_options())?
  let mut events = web.event_source(ticks.body)
  while let Some((event, rest)) = await web.next_event(events)? {
    println(event.event + " " + event.data)
    events = rest
  }
  Ok(())
}

async fn main() effects { Async, Console, FileSystem, Network } {
  println(await fetch())
}
```

```json title="client.json"
{
  "network": ["127.0.0.1:8080"],
  "files": {"root": ".", "allow": ["read", "create"]},
  "file_limit": 67108864
}
```

`public/big.bin` に 5,000,000 バイトのファイルを置き、別々の端末で実行します。

```sh
shiki run server.shiki --policy server.json
shiki run client.shiki --policy client.json
```

```text title="クライアントの出力"
(200, Some("application/octet-stream"))
5000000
Some("5000000")
tick 1
tick 2
tick 3
Ok(())
```

`tick` は 0.5 秒おきに 1 件ずつ表示されます。`curl -N http://127.0.0.1:8080/ticks` でも確認できます。

- `web.upload` は `Reader` の内容を要求の本文として送ります。自分で書き込む場合は `web.start_upload` で書き込み先を受け取り、`web.finish_upload` で本文を終えて応答を待ちます。GET と HEAD では使えず、送信前に `Err` になります。
- サイズが分かっているときは `length` で宣言できます（[送る本文のサイズを宣言する](#送る本文のサイズを宣言する)）。宣言がないと受け付けないサーバーもあります。
- `web.start_upload` で送る場合、応答を読めるのは `web.finish_upload` が戻った後です。大きな本文を双方向に同時に流す用途には使えません。サーバーが要求を読みながら大きな応答を返すと、両方の受信バッファー（フロー制御のウィンドウ）が埋まって止まり、`idle_timeout_ms` の経過後に失敗します。
- 1 回だけ接続する場合は `web.request_stream(address, req, options)` または `web.https_stream(name, address, req, options)` を使います。
- HTTP/1.1 の接続は、本文を最後まで読むと次の要求に使えます。途中で `Io.close` するか本文を手放すと、接続も閉じます。HTTP/2 ではそのストリームだけが終わり、接続は使い続けられます。

## 送る本文のサイズを宣言する

HTTP/1.1 では、本文を合計サイズのないチャンクに分けて送ります。署名付き URL を使うオブジェクトストレージなどは、これを断り `content-length` を求めることがあります。そのときは `length` にバイト数を渡します。

```shiki title="put.shiki"
import std.web

async fn put(client: HttpClient, path: String, file: String) -> Result[Int, String] effects { Async, FileSystem, Network } {
  let source = await Fs.open_reader(file)?
  let size = (await Fs.metadata(file)?).size
  let options = web.StreamOptions { length: Some(size), .. }
  let sent = await web.upload(client, "PUT", path, [], source, options)?
  await web.abort_stream(sent.body)?
  Ok(sent.status)
}
```

- HTTP/1.1 では `content-length` を送り、`transfer-encoding` は付けません。本文は従来どおり少しずつ読みながら送ります。
- 宣言より多く書くと `Err("HTTP stream exceeds N bytes")` になり、その分は送りません。足りないまま終えると `Err("HTTP upload ended after K of N bytes")` です。どちらも要求を中断するので、サーバーが完全な本文と取り違えることはありません。
- 負の値や、`limit` または `stream_limit` を超える値は、送信前に `Err` になります。
- `length` を使えるのは `web.start_upload` と `web.upload` です。ほかの関数に渡すと `Err` になります。`content-length` ヘッダーを自分で付けることはできません。

WASI 0.2 でも使えます。本文が足りないときの誤りは `HTTP stream interrupted` です。

## サーバー送信イベント

`web.respond_events` は `text/event-stream` の応答を始めます。`web.send_event` は `http.ServerEvent` を 1 件ずつ送り、受信側では `web.next_event` が、応答の終わりを待たずに 1 件ずつ返します。

- `http.ServerEvent` のフィールドは `event`、`data`、`id`、`retry` です。`event` を省いたイベントは、受信側で `"message"` になります。
- 送るイベントがしばらくないときは、`http.format_comment("wait")?` の結果を `Io.write` で送ります。受信側はコメントを読み飛ばします。データが届くので、待ち時間の上限にも達しません。
- 再接続は自動では行いません。`events.last_event_id()` の値を `last-event-id` ヘッダーに入れて、要求を送り直します。この値は `web.next_event` が最後に返したイベントの時点の ID です。受信済みでも、まだ返していないイベントの ID は含みません。
- 1 件の上限は 64 KiB です。コメントや改行も含めた受信バイト数で数えます。変えるには `web.event_source_limit(body, limit)` を使います。

テキストの変換だけなら、通信せずに `http.format_event` と `http.parse_events` を使えます。`parse_events` には、行や文字の途中で切れたデータも渡せます。

```shiki
import std.bytes
import std.http

fn main() -> Result[Unit, String] effects { Console } {
  let text = http.format_event(http.ServerEvent { event: "note", data: "雪\n月", .. })?
  let data = bytes.utf8(text)?
  let (parser, first) = http.parse_events(http.event_parser(1000), data.slice(0, 20).unwrap_or([]))?
  println(first.len())
  let (_, rest) = http.parse_events(parser, data.slice(20, data.len()).unwrap_or([]))?
  println((rest[0].event, rest[0].data))
  Ok(())
}
```

```text title="実行結果"
0
("note", "雪\n月")
```

## 上限と待ち時間

| ポリシーのキー | 既定値 | 最大値 | 制限するもの |
| --- | --- | --- | --- |
| `stream_limit` | 64 MiB | 1 GiB | 本文 1 つの合計サイズ。送信と受信で別々に数える |
| `idle_timeout_ms` | 30000 | 600000 | 次のデータが届くまで、または相手が受け取るまでの時間 |
| `timeout_ms` | 10000 | 600000 | 接続と、応答のヘッダーが届くまでの時間。本文を送る場合は、送り終えてから数える |

`web.StreamOptions { limit: 1048576, idle_ms: 5000, .. }` を渡すと、その本文だけ上限を小さくできます。`0` はポリシーの値です。ポリシーより大きい値は `Err` になります。

本文全体にかかる時間は制限しません。`idle_timeout_ms` 以内に何かが届き続ければ、長い応答も受け取れます。受信側の読み取りが遅いと、送信側の `Io.write` は待たされます。先読みしてメモリにためることはありません。

サーバーは、ハンドラーが要求の本文を読まず、応答も始めないまま `timeout_ms` が過ぎると 504 を返します。本文の到着を待っている間は数えません。

## 途中で失敗したとき

ステータスとヘッダーを送った後は、500 に変更できません。ハンドラーが `Err` を返したとき、`Io.close` を呼ばずに書き込み先を手放したときや `Ok` を返したとき、上限や待ち時間を超えたときは、応答を中断します。HTTP/1.1 では接続を閉じ、HTTP/2 では `RST_STREAM` を送ります。受信側は届いた分を読んだ後に `Err("HTTP stream interrupted")` を受け取るので、途中までの本文を完全なものと取り違えません。

| エラー | 意味 |
| --- | --- |
| `HTTP stream interrupted` | 相手が本文を途中でやめたか、接続が切れた |
| `HTTP stream idle timeout` | `idle_timeout_ms` の間、進まなかった |
| `HTTP stream exceeds N bytes` | 本文が上限を超えた |
| `stream closed` | すでに閉じた、または失敗した本文を使った |
| `HTTP response was not completed` | ハンドラーが `Io.close` を呼ばずに `Ok` を返した。`web.serve_stream` の失敗として記録される |

応答を始める前にハンドラーが `Err` を返した場合は、本文が空の 500 を返します。`Task.timeout` などで読み書きを取り消すと、その本文は閉じます。送信中の本文をすぐに中断するには `web.abort_stream(body)` を使います。

HTTP/3 では使えません。WASI 0.2 ではクライアントと HTTP ハンドラーで使えますが、プログラム自身の待ち受けはできません。設計の理由は [ADR 0383](https://github.com/ks250206/shiki-lang/blob/main/specification/0383-http-streaming-and-sse.md) にあります。
