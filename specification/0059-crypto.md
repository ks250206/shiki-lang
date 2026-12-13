# 0059 — OS 乱数、再現可能な標本抽出と暗号

## OS から乱数を取得する

ネイティブインタプリタで `await Random.bytes(n: Int)` の型を `Result[Array[Int], String]` とする。`Uuid.v4` と同じく [非同期操作](0042-concurrency.md) の効果 `Async` と `Random` を要求する。ホストで実行するにはポリシーの `random` が `true` でなければならない。既定では、長さが 0 の場合も `Err("permission denied: Random.bytes")` を返す。

許可を確認した後、0 ≤ n ≤ 65,536 を検査し、OS の乱数源を `getrandom` で読み取る。成功時は 0〜255 の整数をちょうど n 個返す。長さが不正な場合や乱数源の失敗時は `Err` とする。途中までの結果は返さず、擬似乱数で補わない。

## 再現可能な乱数と抽出

[std.random](../crates/shiki-syntax/std/random.shiki) は効果を要求しない。各呼び出しは、先頭引数の `seed: Int` のビット列を符号なし 64 ビットの初期状態とする独立した [SplitMix64](https://prng.di.unimi.it/splitmix64.c) の列を使う。計算は 2 の 64 乗を法とする。シミュレーションと試験用であり、鍵などの秘密の生成には使えない。

戻り値はすべて `Result[Array[T], String]`。件数 `count` と母集団の要素数 `size` は 0〜16,777,216（2 の 24 乗）とし、範囲外は `Err("expected a count in 0..=16777216")` とする。上限は 1 回の生成で 64 ビットの要素を最大 128 MiB に抑える。範囲外の引数、非有限の実数、非有限の演算結果は `Err` とする。

| 呼び出し | T | 規則 |
| --- | --- | --- |
| `uniform(seed, count)` | `F64` | 出力の上位 53 ビットを 2 の 53 乗で割った 0 以上 1 未満の値 |
| `integers(seed, count, low, high)` | `Int` | low 以上 high 未満、low < high を要求 |
| `normal(seed, count, mean, deviation)` | `F64` | 平均 mean、標準偏差 deviation > 0 の正規乱数 |
| `bernoulli(seed, count, probability)` | `Bool` | 0 ≤ probability ≤ 1 とし、一様乱数が probability 未満なら `true` |
| `exponential(seed, count, rate)` | `F64` | 有限の rate > 0 とし、`-log(1-u) / rate` |
| `poisson(seed, count, lambda)` | `Int` | 0 < lambda ≤ 2 の 52 乗の平均 lambda のポアソン乱数 |
| `sample_indices(seed, size, count)` | `Int` | 0 起点の位置を重複なく抽出、count ≤ size を要求 |
| `weighted_indices(seed, weights, count)` | `Int` | 重みに比例した位置の復元抽出 |
| `weighted_choice(seed, items, weights, count)` | 元の要素型 | items と weights の長さの一致を要求し、`weighted_indices` の位置を参照 |
| `sample(seed, values, count)` | 元の要素型 | `sample_indices` の結果を元の配列の添字として順に参照 |
| `shuffle(seed, values)` | 元の要素型 | 件数を元の長さとして `sample` を実行 |

幅 w の整数乱数は、2 の 64 乗を w で割った余り未満の出力を捨て、受理した出力を w で割った余りを使う。1 件につき 128 回で受理できなければ `Err`。位置の抽出は Fisher–Yates 法で、先頭から順に残りの範囲を対象に交換する。正規乱数は 1 件あたり一様乱数 u, v を順に取り、Box–Muller 法の `sqrt(-2 log(1-u)) cos(2πv)` を拡大・平行移動する。指数乱数は 1 件あたり一様乱数 1 個を使う。

ポアソン乱数は lambda < 10 で一様乱数 u を 1 個取り、`exp(-lambda)` から始めて累積確率が u 以上になる最小の k を返す（確率の項が 0 に下がった時点の k で打ち切る）。lambda ≥ 10 では Hörmann の PTRS 法（変換棄却法）を使い、1 回の試行で一様乱数を 2 個取る。棄却判定の `log Γ(k+1)` は 7 以上へずらした Stirling 級数で計算する。128 回で受理できなければ `Err`。

重み付き抽出の重みは 1 個以上、各要素が有限の非負数で、合計が有限の正数でなければならない。前から累積した和 c と一様乱数 u について、`u × 合計 < c[i]` となる最小の i を返す。丸めで該当がない場合は最後の正の重みの位置とする。重みが 0 の位置は選ばれない。

`log`、`exp`、`cos` は実行環境の数学ライブラリではなく、fdlibm（musl の多項式核）を IEEE 754 の四則演算と平方根だけで移植した共通実装を使う。インタプリタと Rust 経由の native・Wasm は実装を共有し、JavaScript も同じ式で計算するため、同じシードからはすべての生成先で同じビット列の値が得られる。

### 状態を持つ生成器

`rng(seed: Int) -> Rng` は SplitMix64 の状態 `seed` を保持する値を返す。`Rng` のフィールドは非公開で、`state()` が現在の状態を返す。`rng(r.state())` は `r` と同じ列を続ける。生成は受け手を変更せず、値と進めた `Rng` の組を返す。同じ `Rng` から再び引くと同じ値になる。シードを受け取る関数は `rng(seed)` から始めた場合と同じ列を使う。たとえば `rng(s).fill_uniform(n)?.0 == uniform(s, n)?` であり、`next_f64` を n 回続けた値とも一致する。

| 呼び出し | 戻り値 | 規則 |
| --- | --- | --- |
| `next_u64()` | `(Int, Rng)` | 64 ビットの出力をそのまま 2 の補数の `Int` とする |
| `next_f64()` | `(F64, Rng)` | `uniform` の 1 件 |
| `next_bool()` | `(Bool, Rng)` | `next_bernoulli(0.5)` と同じ |
| `next_bernoulli(p)` | `Result[(Bool, Rng), String]` | `bernoulli` の 1 件 |
| `next_int(low, high)` | `Result[(Int, Rng), String]` | `integers` の 1 件 |
| `next_range(low, high)` | `Result[(F64, Rng), String]` | 有限の low < high と有限の幅を要求し、`low + (high - low) u` が high 未満になるまで引き直す（128 回まで） |
| `next_normal(mean, deviation)` | `Result[(F64, Rng), String]` | `normal` の 1 件 |
| `next_exponential(rate)` | `Result[(F64, Rng), String]` | `exponential` の 1 件 |
| `next_poisson(lambda)` | `Result[(Int, Rng), String]` | `poisson` の 1 件 |
| `next_index(size)` | `Result[(Int, Rng), String]` | size ≥ 1 とし、`next_int(0, size)` |
| `next_weighted_index(weights)` | `Result[(Int, Rng), String]` | `weighted_indices` の 1 件 |
| `fill_uniform(count)` ほか | `Result[(Array[T], Rng), String]` | `fill_integers`、`fill_normal`、`fill_bernoulli`、`fill_exponential`、`fill_poisson`、`fill_weighted_indices(weights, count)`、`fill_sample_indices(size, count)` も同名の関数と同じ配列を返す |

型引数を持つ抽出はメソッドにできないため、モジュール関数 `next_choice(r, items)`、`next_weighted_choice(r, items, weights)`、`next_sample(r, values, count)`、`next_shuffle(r, values)` とする。いずれも `Result[(T, Rng), String]` または `Result[(Array[T], Rng), String]` を返す。空の items は `Err`、items と weights の長さの不一致も `Err` とする。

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
