---
title: WebRTC でデータを往復する
description: 同じ端末の二つの UDP ポートだけを許可し、WebRTC DataChannel で日本語とバイト列を送受信します。
---

計測結果を一件ずつ送り、順番やバイト列が保たれることを確かめます。試作版の `WebRtc` は、同じ端末の中に送信側と応答側の二つのピアを作ります。応答側は届いたメッセージをそのまま返します。

## 送るデータを決める

次の例はリポジトリの `examples/webrtc.shiki` です。テキストを2件、続けてバイト列を2件送ります。送信ごとに `await` で結果を待ちます。

```shiki title="examples/webrtc.shiki"
async fn main() effects { Async, Network, Console } {
  let a = "127.0.0.1:49020"
  let b = "127.0.0.1:49021"
  println(await WebRtc.loopback(a, b, ["温度 23.5", "測定終了"]))
  println(await WebRtc.loopback_bytes(a, b, [[0, 128, 255], [42]]))
}
```

```text title="実行結果"
Err("permission denied: WebRtc.loopback")
Err("permission denied: WebRtc.loopback_bytes")
```

この結果は権限を渡さずに実行した場合です。`Async` と `Network` は関数に必要な効果を表します。通信を許可するには、実行者が UDP ポートの組を指定します。

## 二つのポートを許可する

`examples/webrtc-policy.json` は次の内容です。配列の先頭が送信側、次が応答側です。ポートが使用中なら、ソースとポリシーの両方で空きポートに変えてください。

```json title="examples/webrtc-policy.json"
{
  "webrtc": [["127.0.0.1:49020", "127.0.0.1:49021"]]
}
```

[ソースを取得](../start/)してリポジトリのルートへ移動し、Cargo の `webrtc` 機能を有効にした CLI で実行します。

```sh
cargo run --locked -p shiki-cli --features webrtc -- run examples/webrtc.shiki --policy examples/webrtc-policy.json
```

```text title="許可した場合の出力"
Ok(["温度 23.5", "測定終了"])
Ok([[0, 128, 255], [42]])
```

各呼び出しは二つのポートを確保して WebRTC の接続を確立し、同じ DataChannel 上で複数のメッセージを往復させます。受信結果を検査してポートを解放するため、例のように続けて同じペアを使えます。

## 使える範囲

| 操作 | 第3引数 | `Ok` の値 |
| --- | --- | --- |
| `WebRtc.loopback(a, b, messages)` | `Array[String]` | 応答を受け取った順に並べた文字列配列 |
| `WebRtc.loopback_bytes(a, b, messages)` | `Array[Array[Int]]` | 0〜255 の整数で表したバイト列の配列 |

- 宛先は両方とも `127.0.0.1` または両方とも `[::1]` にします。ポートは異なる1〜65535の値を使います。`network` や `listen` の許可とは独立しています。
- 1回に1〜32件、1件につき1バイト〜16 KiB、合計64 KiBまで送れます。文字列は UTF-8 のバイト数で数えます。例えば `[[256]]` は送信前に `Err` になります。
- 通信の上限は10秒です。[Task.timeout](../async/) で短い期限も設定できます。失敗時や中止時も、両側のソケットを解放します。
- インタプリタで実行するには `webrtc` 機能付きの CLI が必要です。`--target native --pipeline core` の[単体の実行ファイル](../build/)では、CLI の機能に関係なく使えます。外部ピアへの接続、ブラウザとのシグナリング、音声や映像の送受信は対象外です。
