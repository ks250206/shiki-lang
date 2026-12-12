# 0059 — OS 乱数、再現可能な標本抽出と暗号

## OS から乱数を取得する

ネイティブインタプリタで `await Random.bytes(n: Int)` の型を `Result[Array[Int], String]` とする。`Uuid.v4` と同じく [非同期操作](0042-concurrency.md) の効果 `Async` と `Random` を要求する。ホストで実行するにはポリシーの `random` が `true` でなければならない。既定では、長さが 0 の場合も `Err("permission denied: Random.bytes")` を返す。

許可を確認した後、0 ≤ n ≤ 65,536 を検査し、OS の乱数源を `getrandom` で読み取る。成功時は 0〜255 の整数をちょうど n 個返す。長さが不正な場合や乱数源の失敗時は `Err` とする。途中までの結果は返さず、擬似乱数で補わない。

## 再現可能な乱数と抽出

[std.random](../crates/shiki-syntax/std/random.shiki) は効果を要求しない。各呼び出しは、先頭引数の `seed: Int` のビット列を符号なし 64 ビットの初期状態とする独立した [SplitMix64](https://prng.di.unimi.it/splitmix64.c) の列を使う。計算は 2 の 64 乗を法とする。シミュレーションと試験用であり、鍵などの秘密の生成には使えない。

戻り値はすべて `Result[Array[T], String]`。件数 `count` と母集団の要素数 `size` は 0〜65,536 とする。範囲外の引数、非有限の実数、非有限の演算結果は `Err` とする。

| 呼び出し | T | 規則 |
| --- | --- | --- |
| `uniform(seed, count)` | `F64` | 出力の上位 53 ビットを 2 の 53 乗で割った 0 以上 1 未満の値 |
| `integers(seed, count, low, high)` | `Int` | low 以上 high 未満、low < high を要求 |
| `normal(seed, count, mean, deviation)` | `F64` | 平均 mean、標準偏差 deviation > 0 の正規乱数 |
| `bernoulli(seed, count, probability)` | `Bool` | 0 ≤ probability ≤ 1 とし、一様乱数が probability 未満なら `true` |
| `sample_indices(seed, size, count)` | `Int` | 0 起点の位置を重複なく抽出、count ≤ size を要求 |
| `sample(seed, values, count)` | 元の要素型 | `sample_indices` の結果を元の配列の添字として順に参照 |
| `shuffle(seed, values)` | 元の要素型 | 件数を元の長さとして `sample` を実行 |

幅 w の整数乱数は、2 の 64 乗を w で割った余り未満の出力を捨て、受理した出力を w で割った余りを使う。1 件につき 128 回で受理できなければ `Err`。位置の抽出は Fisher–Yates 法で、先頭から順に残りの範囲を対象に交換する。正規乱数は 1 件あたり一様乱数 u, v を順に取り、Box–Muller 法の `sqrt(-2 log(1-u)) cos(2πv)` を拡大・平行移動する。超越関数の末尾ビットは実行環境に依存し得る。インタプリタと Rust 経由の native・Wasm で実装を共有する。

## 暗号

[std.crypto](../crates/shiki-syntax/std/crypto.shiki) の演算にはネイティブインタプリタで `aws-lc-rs` を用いる。呼び出し元が鍵やソルトを渡し、各関数は効果を要求しない。未対応の生成先では `SHK-B001` とする。

長さの単位はバイト。バイト列の型は `Array[Int]` で各要素は 0〜255、個々の入力は最大 65,536 バイト。表で追加の制約を指定する。戻り値は `Result[T, String]` で、検証関数の成功型は `Bool`、他はバイト列。長さまたは要素の不正は `Err` とし、エラー文には入力内容を含めない。形式が適合して照合に失敗した場合、検証関数は `Ok(false)` を返す。

| 関数 | 演算と入力制約 |
| --- | --- |
| `hmac_sha256(key, message)`、`hmac_sha256_verify(key, message, tag)` | 空でない鍵で HMAC-SHA-256 を計算し、32 バイトのタグ全体を生成・照合 |
| `hkdf_sha256(ikm, salt, info, length)` | RFC 5869 の HKDF-SHA-256 で抽出と展開を実行。鍵素材は空でないこと。ソルトと用途情報は空を許可。出力長は 1〜8,160 |
| `aes256gcm_seal(key, nonce, aad, plaintext)` | AES-256-GCM。32 バイトの鍵と 12 バイトの nonce。追加認証データを認証し、最大 65,520 バイトの平文を暗号化して末尾に 16 バイトのタグを付加 |
| `aes256gcm_open(key, nonce, aad, ciphertext)` | 同じ鍵、nonce、追加認証データとタグ付き暗号文を受け取る。認証に失敗したときは平文を一切渡さず `Err` |
| `ed25519_public(seed)`、`ed25519_sign(seed, message)` | RFC 8032 の Ed25519。32 バイトの秘密のシードから 32 バイトの公開鍵または 64 バイトの署名を得る |
| `ed25519_verify(public_key, message, signature)` | 32 バイトの公開鍵で 64 バイトの署名を検証 |
| `password_hash(password, salt)`、`password_verify(password, salt, digest)` | PBKDF2-HMAC-SHA256 を 600,000 回反復。1〜1,024 バイトのパスワード、16 バイトのソルト、32 バイトの出力。反復回数と出力長は固定 |

AES-GCM の暗号化では、同一鍵に対する nonce の一意性を呼び出し元が保証する。パスワード登録ごとに新しいランダムなソルトを発行し、方式・反復回数・ソルトと出力を組にして保存する。照合にはライブラリの検証関数を使う。Shiki のバイト列は複製可能な通常の値であり、破棄時の消去を保証しない。

[ガイド](../docs/src/content/docs/guide/crypto.md) と [実行例](../examples/crypto.shiki) を参照。[検証試験](../crates/shiki-interpreter/tests/crypto.rs) は RFC 4231、RFC 5869、NIST の AES-GCM、RFC 8032 の既知の出力と PBKDF2 の独立実装による値を照合し、改変、不正な引数、実行許可と再現性を確認する。
