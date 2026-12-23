---
title: シリアルポートから測定値を読む
description: ポート名と設定を指定してバイト列を受け取り、時間切れや権限の不足を処理します。
---

計測器から最大 128 バイトを 1 回読みます。`Serial.open` の引数はポート名、ボーレート、タイムアウトのミリ秒数です。プログラムでは `Async` と `Serial` を宣言し、実行時はポリシーに許可したポートだけを開けます。

```shiki title="examples/serial.shiki"
async fn receive(port: String) -> Result[Array[Int], String] effects { Async, Serial } {
  let device = await Serial.open(port, 115200, 1000)?
  defer {
    let _ = await Serial.close(device)
  }
  await Serial.read(device, 128)
}

async fn main() effects { Async, Serial, Console } {
  println(await receive("/dev/ttyUSB0"))
}
```

```text title="実行結果"
Err("permission denied: Serial.open")
```

## 使うポートだけを許可する

```json title="serial.json"
{"serial_ports":["/dev/ttyUSB0"],"timeout_ms":2000,"receive_limit":1024}
```

接続した機器の説明書で通信条件を確認し、例のポート名をプログラムと設定の両方で合わせます。Windows では `COM3` のように指定します。`shiki run examples/serial.shiki --policy serial.json` で実行します。ホストの OS でデバイスを開く権限も必要です。

- `Serial.open(port, 115200, 1000)` の既定はデータ 8 ビット、パリティなし、ストップ 1 ビットです。`Serial.open_with(port, 9600, 7, "even", 1, 1000)` なら 7 ビット・偶数パリティになります。指定できる範囲は 5〜8 ビット、`"none"`・`"odd"`・`"even"`、ストップ 1 または 2 ビットです。機器が対応していない設定では開けないことがあります。
- `Serial.read(device, 128)` は 1 バイト以上を受け取ると返ります。メッセージの途中で区切られることがあります。読み取り上限はポリシーの `receive_limit` とバイト配列の上限の小さい方です。
- `Serial.write(device, data)` は 0〜255 の整数の配列を最後まで送ります。書き込みが途中で失敗した場合は一部のバイトが届いている可能性があります。
- タイムアウトは 1〜600,000 ms です。読み書き 1 回につき、ポートとポリシーの `timeout_ms` の短い方が適用されます。時間切れは `Err` です。`defer` で `Serial.close` を呼ぶと、早期リターン時にも閉じられます。

この API は CLI のインタプリタと、`--target native --pipeline core` の[単体の実行ファイル](../build/)で使えます。外部機器にはシードや固定された入力を与えられない場合があるため、解析関数を受信処理から分けると、保存したバイト列で再検査できます。
