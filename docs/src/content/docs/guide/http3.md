---
title: HTTP/3 で測定値を送る
description: 試作版の HTTP/3 クライアントを使い、ローカルで証明書、UDP の権限、404 応答とバイナリ本文を確認します。
---

`Http3.request` は1件の要求を QUIC で送り、応答のステータス、ヘッダー、本文をまとめて返します。ネイティブの CLI で試せます。次の例は3バイトの測定値を送ります。まず、権限を付けずに実行します。

```shiki title="examples/http3.shiki"
async fn main() effects { Async, Network, Console } {
  let headers = [("x-sample", "first"), ("x-sample", "second")]
  let result = await Http3.request("sensor.test", "127.0.0.1:4433", "POST", "/samples?n=2", headers, [0, 128, 255])
  println(result)
}
```

```text title="実行結果"
Err("permission denied: Http3.request")
```

`Async` と `Network` は関数が行う処理の宣言です。実際の通信には接続先ごとの許可も必要です。

## 手元のサーバーで往復させる

リポジトリのルートで次を実行します。Rust の試験は使い捨ての証明書を作り、ループバックの空きポートで HTTP/3 サーバーを起動します。外部のサーバーや DNS は使いません。

```sh
cargo test --locked -p shiki-interpreter --features http3 --test http3
```

別の実装と通信するには、Python 3.12 と aioquic を使います。次のコマンドは Linux または macOS の例です。

```sh
cargo build --locked -p shiki-cli --features http3
python3 -m venv .venv
.venv/bin/python -m pip install --only-binary=:all: aioquic==1.9.3
.venv/bin/python scripts/http3_interop.py target/debug/shiki
```

このスクリプトは一時ディレクトリに実行用ポリシーと、接続先を空きポートに変更した上の例を置きます。サーバーはメソッド、パスとクエリ、2つの `x-sample`、本文を確認できたときに、エラー本文を伴う 404 を返します。

```text
Ok((404, [(x-tag, first), (x-tag, second)], [255, 0]))
```

404 は HTTP の応答として受信できたため `Ok` です。繰り返したヘッダーと、UTF-8 としては読めない本文もそのまま取り出せます。

## HTTP の型を共有する

アプリケーションで `std.http` を使っている場合は、`web.http3` に `http.Request` を渡すと同じ形式の `http.Response` を受け取れます。たとえば、ステータスを確認してから `http.header_values(reply.headers, "x-tag")` で同名の値を取得できます。

```shiki
import std.http
import std.web

async fn fetch() -> Result[http.Response, String] effects { Async, Network } {
  let req = http.request("GET", "/status")
  await web.http3("sensor.test", "127.0.0.1:4433", req)
}
```

## 接続先の許可を読む

次は `127.0.0.1:4433` に対する設定例です。

```json
{
  "network": ["127.0.0.1:4433"],
  "http3": ["127.0.0.1:4433"],
  "tls": [{"address": "127.0.0.1:4433", "name": "sensor.test"}]
}
```

`network` は接続先、`http3` はその宛先への HTTP/3 による UDP 通信を許可します。`tls` はその宛先で認める証明書の名前を指定します。`sensor.test` の DNS 検索は行いません。上の設定は公開のルート証明書を使うため、自己署名のテスト証明書は検証できません。試験スクリプトでは `tls` の同じ要素に `ca_der` を追加し、生成した証明書の DER バイト列を整数の配列で渡します。

## 待ち時間とサイズ

標準の待ち時間は最長10秒です。短くする場合は [Task.timeout](../async/) で要求を囲みます。外側の `Result` は待機の成否、内側の `Result` は通信の成否を表します。

```shiki
async fn status() -> Result[Int, String] effects { Async, Network } {
  let reply = (await Task.timeout(500, Http3.request("sensor.test", "127.0.0.1:4433", "GET", "/status", [], [])))??
  Ok(reply.0)
}
```

本文の既定の上限は送受信ともに 64 KiB です。送信には `body_limit`（最大 1 MiB）、受信には `receive_limit`（最大 512 KiB）を指定できます。ヘッダーは各100組、合計64 KiBまでで、受信時には HTTP/3 のフィールドセクションにも64 KiBの上限があります。中止すると接続とソケットを解放します。すでに送信した要求は相手が処理している場合があります。リダイレクトの追跡や HTTP/2 への自動切り替えは行いません。
