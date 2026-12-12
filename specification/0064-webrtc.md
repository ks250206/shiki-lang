# 0064 — ループバック限定の WebRTC DataChannel

[0042 のネットワーク権限](0042-concurrency.md) に、実験的な UDP の接続ペアを追加する。複数のテキストやバイト列を実際に往復させ、メッセージ境界と順序、終了時の解放を検査することが目的である。

## 型と実行環境

`WebRtc.loopback(a, b, messages)` では `T = String`、`WebRtc.loopback_bytes(a, b, messages)` では `T = Array[Int]` とする。`a` と `b` は `String`、`messages` は `Array[T]`。待機後の結果は `Result[Array[T], String]`。どちらも `Async` と `Network` を要求する。呼び出し側の期限とタスクグループの中止を引き継ぐ。

型検査は全ビルドで行う。実行には Cargo 機能 `webrtc` を有効にしたネイティブ CLI のインタプリタを使う。既定ビルドで許可済みの操作を要求したときは必要な機能を `Err` で通知する。WebRTC の依存は通常のビルドに組み込まない。

## 通信の境界

ポリシーの `webrtc` は、送信側と応答側の数値アドレスをこの順に並べたペアの配列とする。両方とも IPv4 の `127.0.0.1` または両方とも IPv6 の `::1` に限定し、異なる非ゼロのポートを要求する。指定ペアとの完全一致が必要である。別々のペアから一方ずつ選ぶこと、順番を逆にすること、`network` や `listen` の許可を転用することを禁止する。`webrtc` は他のネットワーク操作も許可しない。

- 1回に1〜32件、各1バイト〜16 KiB、合計64 KiBまで。文字列は UTF-8 の長さ、バイト列の各成分は0〜255。使用する SCTP 実装が空メッセージを配送しないため、空の要素も入力時に拒否する。権限と全入力を検査してからソケットを確保する。
- どちらかのポートを確保できなければ送信しない。両方の UDP ソケットを同じ操作が所有し、互いのアドレスに接続する。送出時もプロトコル、送信元、宛先を検査する。
- `str0m` に各ピアのホスト候補を一つだけ登録する。SDP のオファーとアンサーは同一プロセス内で生成して交換する。ICE の接続確認、証明書のフィンガープリントを検証する DTLS、SCTP、DCEP を通じて順序保証付きの信頼性のある DataChannel を一つ開く。外部シグナリング、DNS、外部 STUN・TURN サーバー、音声・映像は使わない。
- 応答側は受信した各メッセージを同じチャネルへ書き戻す。両側でチャネル、形式、順序と内容を検査する。成功時には送信側が実際に受信した配列を返す。
- 送信バッファは各128 KiBまで。各ピアの通常処理は最大8192回、終了処理は最大64回の出力ポーリングに制限する。ホスト操作全体は最大10秒。正常時は切断処理の出力も送信する。中止・失敗を含めて操作が終わると両方のソケットを解放し、独立した処理を残さない。

## 検証

[実行例](../docs/src/content/docs/guide/webrtc.md) と [CLI 試験](../crates/shiki-cli/tests/webrtc.rs) で拒否、入出力の上限、再使用を確認する。ハンドシェイク中の中止はインタプリタ内の試験で確認する。

```sh
cargo test --locked --test webrtc
cargo test --locked --features webrtc --test webrtc
cargo test --locked -p shiki-interpreter --features webrtc --lib host::webrtc::
```

独立した実装との試験では、ループバックに限定した [aiortc の応答側](../crates/shiki-interpreter/tests/support/webrtc_peer.py) とテキストを往復させる。応答側を DTLS サーバーに指定して、両実装が送信側を SCTP クライアントとして扱うようにする。この Python プロセスと外部 SDP の読み込みは試験専用である。

```sh
python3 -m venv /tmp/shiki-rtc-test
. /tmp/shiki-rtc-test/bin/activate
python3 -m pip install aiortc==1.14.0
cargo test --locked -p shiki-interpreter --features webrtc --lib aiortc_interoperability -- --ignored
```
