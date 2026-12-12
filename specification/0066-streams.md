# 0066 TCP・WebSocket の非同期受信と HTTP の接続元制限

[0042](0042-concurrency.md)・[0061](0061-http.md)・[0062](0062-websocket.md) の通信機能を拡張する。対象は標準インタプリタ。操作には `Async`、`Network` の両方が必要で、`await` 後の戻り値は `Result[T, String]` とする。接続先の権限、TLS の検証、従来の単発の `exchange` は変更しない。

## 接続と非同期イテレーター

| 操作 | T |
| --- | --- |
| `Tcp.connect(address)` | `TcpStream` |
| `Tcp.send(s, data)`、`Tcp.send_text(s, text)`、`Tcp.send_binary(s, bytes)`、`Tcp.close(s)` | `Unit` |
| `Tcp.recv(s, n)`、`Tcp.recv_binary(s, n)` | `Option[Array[Int]]` |
| `Tcp.recv_text(s, n)` | `Option[String]` |
| `Tcp.chunks(s, n)` | `TcpChunks` |
| `Tcp.next(chunks)` | `Option[Array[Int]]` |
| `WebSocket.connect(address, path)` | `WebSocket` |
| `WebSocket.send(ws, data)`、`WebSocket.close(ws)` | `Unit` |
| `WebSocket.messages(ws)` | `WebSocketMessages` |
| `WebSocket.next(messages)` | `Option[(String, Array[Int])]` |

- `send` の引数 `data` は `String` または `Array[Int]`。文字列は UTF-8、配列の要素は 0〜255 とする。送信上限は 1 回 64 KiB。型を限定する `send_text` と `send_binary` も両方の接続で使える。
- `TcpChunks` と `WebSocketMessages` は共有可能な不透明な資源。作成時に受信を開始せず、`next` ごとに最大 1 件を消費する。直接の受信と同じ読み取り位置を使う。複製してもデータは複製されない。正常な終端以降の `next` は `Ok(None)` を返す。途中の失敗は `Err` と区別する。
- TCP はバイトストリームで、送信と受信の区切りは独立。`n: Int` は受信 1 回の最大バイト数で、1 以上 [`receive_limit`](0065-host-files-process.md) 以下とする。`recv`、`recv_binary`、`recv_text` は `n` を省略でき、その場合 `receive_limit` を使う。`recv` と `recv_binary` は同義。TCP の受信が EOF に達しても送信側は閉じない。
- `recv_text` は完全な UTF-8 の文字までを返し、末尾の未完の文字の先頭 1〜3 バイトを次の読み取りに引き継ぐ。最初の文字が不完全なら続きを待つ。`n` がその文字に足りない場合はバイトを保持して `Err` を返す。無効な UTF-8 と文字の途中の EOF は `Err` とし接続を閉じる。バイト単位の読み取りでも保持したバイトから順に消費する。
- WebSocket は再構成した 1 メッセージを `recv` と同じ `("text", bytes)` または `("binary", bytes)` で返す。正常な close と空メッセージを区別する。制御フレームは返さない。TLS 接続やサーバー側からも使用できる。

## 競合と中止

TCP の読み取りと書き込みは方向ごとに同時に 1 件、WebSocket は送受信合わせて同時に 1 件まで。競合は直ちに `Err` を返す。明示的な `close` は同じ接続を使う全ハンドルに作用し、再度呼び出せる。最後の参照を破棄した場合も資源を解放する。

送受信中にホストの `timeout_ms`、`Task.timeout`、または `Task.select` 等による中止が発生すると、接続を閉じて全ハンドルを無効化する。送信済みの部分は取り消せない。既存の `Tcp.read` に限り中止後も読み取りを再開でき、EOF は空配列である。

## HTTP の受信許可

`Http.serve_once`、`Http.listen`、`Https.listen` では `listen` に指定した 0 以外のポート付きアドレスだけを使用できる。`http_clients` の指定がない待受先は、待受アドレスも接続元もループバックに限る。

```json
{
  "listen": ["192.0.2.10:8080", "[2001:db8::1]:8443"],
  "http_clients": [
    {"address": "192.0.2.10:8080", "allow": ["192.0.2.0/24"]},
    {"address": "[2001:db8::1]:8443", "allow": ["2001:db8::25/128"]}
  ]
}
```

`http_clients` は待受アドレスごとの許可の配列。`address` はポートを含めて照合し、`allow` に指定した IPv4・IPv6 の CIDR のいずれかに含まれる接続元だけを許可する。ループバックを暗黙には追加しない。同じ待受先の重複、ポート 0、空の `allow`、不正な CIDR、ホスト部が 0 でないネットワークアドレスはポリシー読み込み時に拒否する。

接続元は OS が返した相手のアドレスを使い、IPv4 射影 IPv6 アドレスは IPv4 として照合する。TLS ハンドシェイクや HTTP の解析より先に判定する。拒否した接続は直ちに閉じる。`Http.serve_once` は拒否時に `Err` で終了し、継続型のサーバーは次の接続を待つ。HTTPS には引き続き `tls_listen` が必要。`network`、WebSocket の待受、他のポートの許可には影響しない。
