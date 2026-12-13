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
- `exponential(seed, count, rate)` は平均 `1 / rate` の指数分布、`poisson(seed, count, lambda)` は平均 `lambda` のポアソン分布、`weighted_choice(seed, items, weights, count)` は重みに比例した復元抽出です。位置だけ必要なら `weighted_indices(seed, weights, count)` を使います。
- 1 回に生成できる件数と母集団の大きさは 0〜16,777,216（2 の 24 乗）です。20 万点のモンテカルロ法も 1 回で生成できます。母集団を超える抽出や範囲外の確率などは `Err` になります。シードを固定した結果は予測できるため、鍵やトークンの生成には使えません。

## 生成器の状態を受け渡す

`random.rng(seed)` は状態を持つ生成器 `Rng` を作ります。`Rng` は値なので書き換わりません。`next_f64()` などは生成した値と次の生成器の組を返します。ループでは次の生成器を変数に代入して進めます。同じ `Rng` から 2 回引くと同じ値になります。

```shiki
import std.random

fn estimate_pi(seed: Int, points: Int) -> F64 {
  let mut rng = random.rng(seed)
  let mut inside = 0
  for i in 0..<points {
    let (x, after_x) = rng.next_f64()
    let (y, after_y) = after_x.next_f64()
    if x * x + y * y < 1.0 { inside = inside + 1 }
    rng = after_y
  }
  4.0 * inside.to_f64() / points.to_f64()
}

fn main() effects { Console } {
  println(estimate_pi(2026, 200000))
  let (rolls, next) = random.rng(7).fill_integers(5, 1, 7).unwrap()
  println(rolls)
  let (arrivals, _) = next.next_poisson(3.5).unwrap()
  println(arrivals)
  println(random.exponential(7, 3, 2.0))
  println(random.weighted_choice(7, ["晴", "曇", "雨"], [5.0, 3.0, 2.0], 6))
}
```

```text title="実行結果"
3.14466
[4, 1, 1, 4, 5]
2
Ok([0.24700862987915123, 0.008465407658603518, 1.1551104891865704])
Ok([晴, 晴, 雨, 曇, 晴, 晴])
```

- 1 件ずつ引くメソッドは `next_u64()`、`next_f64()`、`next_bool()`、`next_bernoulli(p)`、`next_int(low, high)`、`next_range(low, high)`、`next_normal(mean, deviation)`、`next_exponential(rate)`、`next_poisson(lambda)`、`next_index(size)`、`next_weighted_index(weights)` です。引数を検査するメソッドは `Result` を返します。
- まとめて引くメソッドは `fill_uniform(count)`、`fill_integers(count, low, high)`、`fill_normal`、`fill_bernoulli`、`fill_exponential`、`fill_poisson`、`fill_weighted_indices(weights, count)`、`fill_sample_indices(size, count)` です。配列と次の生成器を返します。
- 要素を返す抽出はモジュール関数 `random.next_choice(rng, items)`、`random.next_weighted_choice(rng, items, weights)`、`random.next_sample(rng, values, count)`、`random.next_shuffle(rng, values)` です。`rng |> random.next_choice(items)` とも書けます。
- `random.rng(seed)` の列はシードを受け取る関数と同じです。`random.rng(s).fill_uniform(n)` の配列は `random.uniform(s, n)` と一致し、`next_f64()` を n 回呼んだ値とも一致します。`rng.state()` で状態を保存し、`random.rng(state)` で同じ位置から再開できます。
- インタプリタ、ネイティブ、WebAssembly、JavaScript の各生成先で同じシードから同じビット列の値が得られます。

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
