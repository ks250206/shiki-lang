---
title: 乱数を使い分けてデータを保護する
description: シードから抽出結果を再現し、OS 乱数で作った鍵で測定値を暗号化します。復号時にラベルの変更も検出します。
---

## 抽出したデータを再現する

4 台のセンサーから 2 台を選んで試験します。`std.random` の関数は、呼び出すたびに渡したシードから擬似乱数を作ります。0 を指定すると、次の例では 4 台目と 2 台目をこの順に選びます。

[Playground でシードを変更して試す](../../playground/?example=sampling)

```shiki
import std.random

fn main() effects { Console } {
  let sensors = [101, 102, 103, 104]
  println(random.sample(0, sensors, 2))
  println(random.shuffle(0, sensors))
  println(random.integers(0, 4, 0, 10))
}
```

```text title="実行結果"
Ok([104, 102])
Ok([104, 102, 101, 103])
Ok([5, 0, 9, 4])
```

- `sample` は同じ位置を 2 度選びません。`shuffle` は全件を選びます。どちらも元の配列を保ちます。位置だけ必要なら `sample_indices(seed, size, count)` を使います。
- `integers(seed, count, low, high)` は `low` 以上 `high` 未満の整数を返します。`uniform(seed, count)` は 0 以上 1 未満の実数、`normal(seed, count, mean, deviation)` は平均と標準偏差を指定した正規乱数、`bernoulli(seed, count, p)` は確率 `p` で `true` になる列です。
- 件数と母集団の大きさは 0〜65,536 です。母集団を超える抽出や範囲外の確率などは `Err` になります。シードを固定した結果は予測できるため、鍵やトークンの生成には使えません。

## 測定値とラベルを一緒に認証する

CLI のインタプリタで `examples/crypto.shiki` を実行します。AES-256-GCM は測定値を暗号化し、認証タグを末尾に付けます。ラベルは暗号化せず、追加認証データとして扱います。ラベルだけを変更しても復号が失敗することを `assert` で確かめます。

```shiki title="examples/crypto.shiki"
import std.bytes
import std.crypto

async fn roundtrip() -> Result[Bool, String] effects { Async, Random } {
  let key = (await Random.bytes(32))?
  let nonce = (await Random.bytes(12))?
  let label = bytes.utf8("reading/v1")?
  let message = bytes.utf8("東京 21.5")?
  let sealed = crypto.aes256gcm_seal(key, nonce, label, message)?
  let opened = crypto.aes256gcm_open(key, nonce, label, sealed)?
  let wrong = bytes.utf8("reading/v2")?
  assert crypto.aes256gcm_open(key, nonce, wrong, sealed).is_err()
  Ok(opened == message)
}

async fn main() effects { Async, Random, Console } {
  println(await roundtrip())
}
```

```text title="実行結果"
Err(permission denied: Random.bytes)
```

`await Random.bytes(n)` は OS から 0〜65,536 バイトの乱数を受け取ります。効果 `Async` と `Random` を宣言し、実行時にも乱数の利用を許可します。次の内容を `policy.json` に保存してください。

```json title="policy.json"
{"random": true}
```

```sh
shiki run examples/crypto.shiki --policy policy.json
```

成功すると `Ok(true)` と表示されます。例では 32 バイトの鍵を毎回作り、暗号化は 1 回だけ行います。同じ鍵で複数回暗号化する場合は、鍵ごとに 12 バイトの nonce が重複しないように管理してください。復号するには鍵に加えて、元の nonce、ラベル、タグ付き暗号文が必要です。

## 用途に合わせて関数を選ぶ

`std.crypto` のバイト列は 0〜255 の `Int` の配列です。各入力は最大 65,536 バイトです。AES-GCM で暗号化する平文はタグの 16 バイトを差し引いた 65,520 バイトまでです。文字列との変換には [std.bytes](../standard/) を使います。以下の検証関数は、正しい形式で値が一致しない場合に `Ok(false)` を返します。長さの誤りや範囲外のバイトは `Err` です。AES-GCM の認証に失敗した場合も `Err` になり、平文は渡されません。

| 目的 | 関数と注意点 |
| --- | --- |
| 共通の秘密鍵でメッセージを認証する | `hmac_sha256` でタグを作り、`hmac_sha256_verify` で 32 バイト全体を照合します。 |
| 用途ごとの鍵を導く | `hkdf_sha256` に十分な乱数を含む鍵素材、ソルト、用途を区別する情報、出力長（1〜8,160 バイト）を渡します。 |
| 公開鍵で署名を検証する | `ed25519_public` と `ed25519_sign` に秘密の 32 バイトのシードを渡します。`ed25519_verify` には信頼できる公開鍵、メッセージ、署名を渡します。 |
| パスワードを照合する | 登録ごとに `Random.bytes(16)` で新しいソルトを作り、`password_hash` の結果とソルト、方式と反復回数を保存します。`password_verify` は PBKDF2-HMAC-SHA256 を 600,000 回反復して照合します。 |

秘密の値も通常の配列と同様にコピーされます。鍵、パスワード、秘密のシードを画面やログに出力しないでください。
