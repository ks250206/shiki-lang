# ADR 0062 — WebSocket の継続接続

採用。ネイティブインタプリタで、HTTP/1.1 Upgrade による WebSocket の接続と受け付けを提供する。平文の `ws` と、サーバーの証明書を検証する `wss` で同じメッセージ API を使う。[ガイド](../docs/src/content/docs/guide/websocket.md) と [ループバックの例](../examples/websocket/) を参照。

## 操作と型

すべての操作に `Async` と `Network` の効果が必要。表は `await WebSocket.` に続く呼び出しと、結果 `Result[T, String]` の成功時の型 `T` を示す。`address`、`path`、`name`、`text` は `String`、`bytes` は `Array[Int]`、`socket` は `WebSocket`。

| 呼び出し | T | 動作 |
| --- | --- | --- |
| `connect(address, path)` | `WebSocket` | 平文で接続する |
| `connect_tls(name, address, path)` | `WebSocket` | TLS で接続する |
| `accept(address, path)` | `WebSocket` | 平文で 1 件受け付ける |
| `accept_tls(address, path)` | `WebSocket` | TLS で 1 件受け付ける |
| `send_text(socket, text)` | `Unit` | UTF-8 テキストを 1 件送る |
| `send_binary(socket, bytes)` | `Unit` | バイナリを 1 件送る |
| `recv(socket)` | `Option[(String, Array[Int])]` | 種類を表す `"text"` または `"binary"` とバイト列を返す |
| `recv_text(socket)` | `Option[String]` | テキストを 1 件受け取る |
| `recv_binary(socket)` | `Option[Array[Int]]` | バイナリを 1 件受け取る |
| `close(socket)` | `Unit` | 接続を終了する |
| `exchange(address, path, text)` | `String` | 従来の平文クライアント。テキストを 1 往復して閉じる |

`WebSocket` はホストが生成する不透明なハンドル。ユーザー定義型が同名の場合はその宣言を優先する。ハンドルを複製しても同一の接続を参照する。同期しているため並行タスクへの受け渡しが可能。

## 接続と許可

- `address` はポート番号が 0 でない数値 IP アドレスとポートの組。接続にはポリシーの `network`、待受けには `listen` との完全一致が必要。待受けはループバックに限定する。接続元もループバックであることを確認する。
- `connect_tls` はさらに `tls` に `address` と DNS 名 `name` が一致する項目を要求する。指定アドレスへ直接接続し、`name` を SNI・サーバー証明書の名前検証・HTTP Host に使う。公開 CA またはその項目の `ca_der` で検証する。名前解決、リダイレクトの追跡、検証失敗時の平文への切替えは行わない。
- `accept_tls` はさらに `tls_listen` の同じアドレスに読み込み済みのサーバー証明書と秘密鍵を要求する。ホストが `Policy::load` でポリシーファイルのディレクトリを基準に DER 証明書と PKCS#8 DER 秘密鍵を読み込む。Shiki から鍵の内容やファイルを指定できない。クライアント証明書による認証は行わない。
- `path` は 1 個の `/` で始まる 64 KiB 以内の可視 ASCII 文字列。クエリを含められる。空白、制御文字、`#`、バックスラッシュを拒否する。サーバーはリクエストのパスとクエリを復号せず完全一致で照合する。異なる場合や絶対 URI の場合は HTTP 404 を返す。パスは接続相手の認証には使えない。
- `accept` と `accept_tls` は 1 件の TCP 接続を受け付けた時点で待受けソケットを閉じる。TLS や Upgrade に失敗した場合は `Err` を返す。さらに受け付けるには再度呼び出す。各操作で明示的に `await` する間だけ通信を進める。

## メッセージと終了

1. 送受信ともフレームと再構成後のメッセージをそれぞれ 64 KiB 以下に制限する。バイト列の整数は 0〜255。範囲外や送信サイズ超過は書き込み前に `Err` とし、接続は維持する。
2. 受信は分割フレームを連結し、テキストの UTF-8 を検証する。`recv` のテキストも UTF-8 バイト列。Ping に Pong で応答し、制御フレームはメッセージとして返さない。`recv_text` と `recv_binary` は種類の異なる 1 件を消費して `Err` を返し、接続は維持する。
3. 相手から Close を受信したら応答を試み、接続を解放して `Ok(None)` を返す。空のメッセージは `Ok(Some(...))` で区別できる。予期しない切断や不正なフレーム、送受信中の I/O エラーでは接続を破棄して `Err` を返す。
4. `close` は通常 Close を送信し、相手の応答を待たず接続を解放する。すでに閉じたハンドルへの `close` は成功する。以降の送受信は全ての別名で `Err`。最後の参照が失われた場合もソケットと接続枠を解放する。

## 上限と中止

- ポリシー 1 個につき、継続接続の開始待ちと接続中の合計を 32 件までとする。上限では空き待ちをせず `Err` を返す。接続失敗でも枠は戻る。
- 1 接続につき送受信は同時に 1 操作まで。競合した操作は即座に `Err(WebSocket busy)` を返す。別名からの `close` は待機中の操作を中止できる。その場合は Close の送信を保証しない。
- それぞれの操作は最長 10 秒で、`Task.timeout` の短い期限とタスクグループの中止を優先する。通信の途中で中止した接続は再利用しない。送信済みのデータは取り消せない。操作の間に接続を保持する時間にはこの期限を課さない。

## 検証

[WebSocket のテスト](../crates/shiki-interpreter/tests/websocket.rs) はループバック上の平文・TLS 両端、証明書名の不一致、権限とパス、メッセージの種類とサイズ、Ping、別名の中止、接続数と解放を確認する。従来の `exchange` は [非同期処理のテスト](../crates/shiki-interpreter/tests/async.rs) で確認する。

```sh
cargo test --locked -p shiki-interpreter --test suite concurrency::
cargo test --locked -p shiki-interpreter --test websocket --test async --test guide
```
