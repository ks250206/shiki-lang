---
title: 乱数を使い分けてデータを保護する
description: シードから抽出結果を再現し、OS 乱数で作った鍵で測定値を暗号化します。ハッシュ関数の選び方、大きなデータの逐次ハッシュ、UUID・ULID・nanoid の生成も扱います。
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
Ok(["晴", "晴", "雨", "曇", "晴", "晴"])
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
  let key = await Random.bytes(32)?
  let nonce = await Random.bytes(12)?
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
Err("permission denied: Random.bytes")
```

`await Random.bytes(n)` は OS から 0〜65,536 バイトの乱数を受け取ります。効果 `Async` と `Random` を宣言し、実行時にも乱数の利用を許可します。次の内容を `policy.json` に保存してください。

```json title="policy.json"
{"random": true}
```

```sh
shiki run examples/crypto.shiki --policy policy.json
```

成功すると `Ok(true)` と表示されます。例では 32 バイトの鍵を毎回作り、暗号化は 1 回だけ行います。同じ鍵で複数回暗号化する場合は、鍵ごとに 12 バイトの nonce が重複しないように管理してください。復号するには鍵に加えて、元の nonce、ラベル、タグ付き暗号文が必要です。

実務コードでは、4 引数すべてが `Array[Int]` になる `aes256gcm_seal(key, nonce, aad, plaintext)` の引数取り違えを防ぐため、名前付きフィールドの `crypto.AeadKey` と `aes256gcm_seal_with` / `aes256gcm_open_with` を使うことを推奨します。パイプライン `|>` と組み合わせて次のように書けます。

```shiki
import std.bytes
import std.crypto

fn seal_demo(key: Array[Int], nonce: Array[Int]) -> Result[Bool, String] {
  let aead = crypto.AeadKey { key: key, aad: bytes.utf8("reading/v1")? }
  let message = bytes.utf8("東京 21.5")?
  let sealed = message |> crypto.aes256gcm_seal_with(aead, nonce)?
  let opened = sealed |> crypto.aes256gcm_open_with(aead, nonce)?
  Ok(opened == message)
}
```

`std.crypto` の関数は、`--target native` と `--target wasm` の生成コードでもインタプリタと同じバイト列とエラーを返します（[ADR 0182](https://github.com/ks250206/shiki-lang/blob/main/specification/0182-aot-crypto.md)）。インタプリタは aws-lc を、生成コードは RustCrypto のクレートを使います。配布版には必要なプロバイダーが含まれ、オフラインでビルドできます。Node.js で動かす JavaScript の出力でも、`node:crypto` を使って同じバイト列とエラーを返します（[ADR 0187](https://github.com/ks250206/shiki-lang/blob/main/specification/0187-javascript-crypto.md)）。`node:crypto` のないブラウザでは最初の呼び出しが `SHK-B001` になり、Playground ではビルド時に `SHK-B001` になります。この例の `Random.bytes` は、ネイティブと WASI の生成コードでも `shiki run --target native` または `--target wasm` に同じ `--policy policy.json` を付けると使えます（[ADR 0188](https://github.com/ks250206/shiki-lang/blob/main/specification/0188-aot-random-bytes-and-uuid.md)）。JavaScript の出力と Playground では使えません。

## ハッシュ関数を選ぶ

`std.hash` の `digest(algorithm, data)` は、列挙型 `Algorithm` で選んだ方式のダイジェストをバイト列で返します。`digest_hex` は小文字の 16 進文字列を返します。すべての方式を依存クレートなしの Rust で実装しており、インタプリタ、ネイティブ、WebAssembly で同じバイト列になります。

```shiki
import std.bytes
import std.hash

fn main() effects { Console } {
  let data = bytes.utf8("東京 21.5").unwrap_or([])
  for algorithm in [hash.Sha256, hash.Sha3_256, hash.Blake3, hash.Xxh3_128] {
    println(hash.name(algorithm) + " " + hash.digest_hex(algorithm, data).unwrap_or("?"))
  }
  println(hash.xxh64(data, 0))
  let key = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
  println(hash.siphash24(key, data))
}
```

```text title="実行結果"
sha256 4bb1e84fd0b1a36f3f1eca9b7d40a5ccbc863649e9e53354e57e5715c3ba43f3
sha3-256 51adfb59f66eebc8f6b441a06e076ebd9df5a179667ecac0e1dedd25f8732456
blake3 f094e7c8cb51c220103bdb45046edb90f14181bc1000581133cd62d8bd93e6e2
xxh3-128 4e70d2d8e99335e3056930032b7f40f9
Ok(-2841099351367639519)
Ok(-1601532152038546322)
```

| 方式 | 用途と注意点 |
| --- | --- |
| `Sha256`、`Sha512` | 改ざん検出とデジタル署名の前処理。迷ったらこれを使います。 |
| `Sha3_256`、`Sha3_512` | FIPS 202 の SHA-3（Keccak-f[1600]、区切り 0x06）。SHA-2 と異なる構造が必要な場合に使います。 |
| `Blake3` | 高速な暗号学的ハッシュ。`blake3_keyed(key, data)` は 32 バイトの秘密鍵を使う MAC、`blake3_derive_key(context, material)` は鍵の導出、`blake3_xof(data, length)` は 1〜65,536 バイトの可変長出力です。 |
| `Xxh64`、`Xxh3_128` | 非暗号学的なチェックサム。信頼できるデータの重複検出や分割に使います。`xxh64(data, seed)` は 64 ビット値を `Int` のビット列として、`xxh3_128(data, seed)` は 16 進文字列で返します。 |
| `siphash24(key, data)` | 16 バイトの秘密鍵を使う SipHash-2-4。利用者が選んだキーを入れるハッシュ表で、衝突攻撃を防ぎます。 |
| `Md5`、`Sha1` | **互換性専用**です。衝突を実際に作れるため、署名、パスワード、新しい完全性検査には使えません。既存の形式や公開済みのチェックサムを照合するためだけに使います。 |

- 1 回の呼び出しで渡せるのは 16 MiB（ブラウザのインタプリタと WASM では 1 MiB）までです。範囲外のバイトや未知の方式名は `Err` です。xxHash 以外にシードを渡す `hasher_seeded` も `Err` になります。
- 各方式は公開されたテストベクトル（RFC 1321、FIPS 180-4、FIPS 202、BLAKE3 の `test_vectors.json`、xxHash の `sanity_test_vectors.h`、SipHash の参照実装）で検査しています。

## 大きなデータを分けてハッシュする

`hash.hasher(algorithm)` は逐次処理用の `Hasher` を作ります。`update` は新しい `Hasher` を返し、元の値は変わりません。ファイルを行ごとに読む場合など、全体を 1 つの配列に連結せずにダイジェストを計算できます。

```shiki
import std.bytes
import std.hash

fn absorb(lines: Array[String]) -> Result[hash.Hasher, String] {
  let mut hasher = hash.hasher(hash.Sha256)
  for line in lines {
    hasher = hasher.update_text(line + "\n")?
  }
  Ok(hasher)
}

fn main() effects { Console } {
  let hasher = absorb(["time,value", "0,21.5", "1,21.7"]).unwrap_or(hash.hasher(hash.Sha256))
  println(hasher.len())
  println(hasher.finish_hex())
  println(hash.sha256(bytes.utf8("time,value\n0,21.5\n1,21.7\n").unwrap_or([])))
}
```

```text title="実行結果"
25
Ok("4cb26ddb0def20f27d5cf7e15a22b77aaf1d066ee26e1ae8e90844644dd8f514")
Ok("4cb26ddb0def20f27d5cf7e15a22b77aaf1d066ee26e1ae8e90844644dd8f514")
```

- 1 回の `update` は `digest` と同じ上限を持ち、合計は 2^61 − 1 バイトまでです。合計が上限を超える前に `Err` を返し、長さの計数が桁あふれすることはありません。`len()` は取り込んだバイト数です。
- 同じ途中状態から 2 通りの続きを計算できます。共通の前置きを 1 回だけ処理して使い回せます。
- 内部状態はバイト列で保持し、呼び出しのたびに形式を検査します。壊れた状態は `Err` になります。状態に秘密の値を入れても保護はされません。

## メッセージ認証コードを計算する

`hash.hmac(algorithm, key, message)` は RFC 2104 の HMAC です。`Sha256`、`Sha512`、`Sha3_256`、`Sha3_512` と、互換性専用の `Md5`、`Sha1` を指定できます。`hmac_verify` はタグ全体を一定時間で比較し、一致しなければ `Ok(false)` を返します。

```shiki
import std.bytes
import std.hash

fn main() effects { Console } {
  let key = bytes.utf8("Jefe").unwrap_or([])
  let message = bytes.utf8("what do ya want for nothing?").unwrap_or([])
  let tag = hash.hmac(hash.Sha512, key, message).unwrap_or([])
  println(bytes.hex(tag.slice(0, 16).unwrap_or([])))
  println(hash.hmac_verify(hash.Sha512, key, message, tag))
  println(hash.hmac_verify(hash.Sha512, key, bytes.utf8("changed").unwrap_or([]), tag))
}
```

```text title="実行結果"
Ok("164b7a7bfcf819e2e395fbe73b56e0a3")
Ok(true)
Ok(false)
```

この例は RFC 4231 のテストケース 2 です。CLI のインタプリタとネイティブ・WASI の生成コードでは `std.crypto` の `hmac_sha512` と `hmac_sha512_verify` も使えます。こちらは `hmac_sha256` と同じ暗号ライブラリを使います。

## 識別子を作る

`std.uuid`、`std.ulid`、`std.nanoid` は、時刻と乱数を引数で受け取る純粋な関数と、`Clock` と `Random` の効果で取得する非同期関数を両方用意しています。純粋な関数はすべての生成先で同じ結果になり、テストで値を固定できます。

```shiki
import std.uuid
import std.ulid
import std.nanoid

fn ids() -> Result[String, String] {
  let user = uuid.v5_text(uuid.namespace_url(), "https://example.com/users/42")?
  let random = [8, 247, 92, 11, 63, 141, 2, 77, 190, 16, 34, 85, 120, 201, 7, 66]
  let session = uuid.v4_from(random)?
  let generator = ulid.monotonic()
  let (first, next) = generator.next(1767225600000, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10])?
  let (second, _) = next.next(1767225600000, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0])?
  let short = nanoid.from_random("0123456789abcdef", 8, random)?.unwrap_or("?")
  Ok([user.to_string(), session.to_string(), first.to_string(), second.to_string(), short].join("\n"))
}

fn main() effects { Console } {
  println(ids())
}
```

```text title="実行結果"
Ok("38fcaf6d-63bc-5c9f-8a4f-de8cf4e651ed\n08f75c0b-3f8d-424d-be10-225578c90742\n01KDVDNA00041061050R3GG28A\n01KDVDNA00041061050R3GG28B\n520ed2df")
```

| 識別子 | 関数と注意点 |
| --- | --- |
| UUID v4 | `await uuid.v4()` は OS の乱数を使います。`uuid.v4_from(bytes16)` は渡した 16 バイトのうち版（4）と変種（10）のビットだけを置き換えます。 |
| UUID v5・v3 | `uuid.v5(namespace, name)` は SHA-1、`uuid.v3` は MD5 を使う名前ベースの UUID です。同じ名前空間と名前からは常に同じ値になり、秘密にも乱数にもなりません。名前空間は `namespace_dns()`、`namespace_url()`、`namespace_oid()`、`namespace_x500()` です。新しく作る場合は v5 を選びます。 |
| UUID の定数と版 | `uuid.nil()` はすべて 0、`uuid.max()` はすべて 1 です。`version()` は版の番号（nil は 0、max は 15）を返します。 |
| ULID | 48 ビットの Unix ミリ秒と 80 ビットの乱数を Crockford Base32 の 26 文字で表します。文字列の順序が時刻の順序になります。`ulid.parse` は大文字・小文字を区別せず、I・L・O・U と 128 ビットを超える値を拒否します。`await ulid.new()` は現在時刻と OS の乱数を使います。 |
| 単調増加する ULID | `ulid.monotonic()` の `next(millis, random)` は、同じミリ秒または時計が戻った場合に前回の時刻を保ったまま乱数部に 1 を足します。2^80 個を超えると `Err` を返し、値は巻き戻りません。`await ulid.next_monotonic(generator)` は時計と乱数を取得します。 |
| nanoid | `nanoid.from_random(alphabet, size, random)` は参照実装の `customRandom` と同じ手順で、バイトを 2^k − 1 で切り詰め、文字数を超えた値を捨てます。剰余による偏りはありません。文字は 2〜256 個で重複不可、長さは 1〜1,024 です。乱数が足りなければ `Ok(None)` です。`await nanoid.new()` は URL で使える 64 文字から 21 文字を作ります。 |

OS の乱数を使う `uuid.v4()`、`ulid.new()`、`ulid.next_monotonic`、`nanoid.new()`、`nanoid.generate` は、ポリシーファイルで `"random": true` を許可してください。`ulid.new()` と `ulid.next_monotonic` では、インタプリタ、WASI、Wasm-GC、JavaScript で `"clock": true` も必要です。Native の既定経路と `--pipeline core` では `"clock": true` を省略できます。`"clock": false` を指定すると時刻の読み取りを拒否します。Native で `clock` キーを拒否するのは `--pipeline legacy` だけです。テストでは `Random.handle` と `Clock.handle` で乱数と時刻を差し替えられます。

## 用途に合わせて関数を選ぶ

`std.crypto` のバイト列は 0〜255 の `Int` の配列です。各入力は最大 65,536 バイトです。AES-GCM で暗号化する平文はタグの 16 バイトを差し引いた 65,520 バイトまでです。文字列との変換には [std.bytes](../standard/) を使います。以下の検証関数は、正しい形式で値が一致しない場合に `Ok(false)` を返します。長さの誤りや範囲外のバイトは `Err` です。AES-GCM の認証に失敗した場合も `Err` になり、平文は渡されません。

| 目的 | 関数と注意点 |
| --- | --- |
| 共通の秘密鍵でメッセージを認証する | `hmac_sha256` でタグを作り、`hmac_sha256_verify` で 32 バイト全体を照合します。64 バイトのタグが必要なら `hmac_sha512` と `hmac_sha512_verify` を使います。 |
| 用途ごとの鍵を導く | `hkdf_sha256` に十分な乱数を含む鍵素材、ソルト、用途を区別する情報、出力長（1〜8,160 バイト）を渡します。 |
| 公開鍵で署名を検証する | `ed25519_public` と `ed25519_sign` に秘密の 32 バイトのシードを渡します。`ed25519_verify` には信頼できる公開鍵、メッセージ、署名を渡します。 |
| パスワードを照合する | 登録ごとに `Random.bytes(16)` で新しいソルトを作り、`password_hash` の結果とソルト、方式と反復回数を保存します。`password_verify` は PBKDF2-HMAC-SHA256 を 600,000 回反復して照合します。 |

秘密の値も通常の配列と同様にコピーされます。鍵、パスワード、秘密のシードを画面やログに出力しないでください。
