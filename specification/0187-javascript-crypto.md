# ADR 0187 — JavaScript で `std.crypto` を使う

採用。対象は JavaScript の出力（`shiki run --target js` と `shiki build --target js` のモジュール）。言語の意味、構文、予約語、演算子、prelude の名前、インタープリター、ネイティブ、WASM は変えない。Issue #221 の「JS・native・wasm で使えない std を順に移植する」のうち `std.crypto` に対応する。

```shiki
import std.bytes
import std.crypto

fn main() effects { Console } {
  let key = Array.filled(32, 7)
  let nonce = Array.filled(12, 1)
  let label = bytes.utf8("reading/v1").unwrap()
  let sealed = crypto.aes256gcm_seal(key, nonce, label, bytes.utf8("東京 21.5").unwrap()).unwrap()
  println(bytes.hex(sealed))
  println(crypto.aes256gcm_open(key, nonce, label, sealed).map(fn(m: Array[Int]) { bytes.from_utf8(m) }))
  println(crypto.aes256gcm_open(key, nonce, [], sealed))
}
```

```text title="実行結果（interpreter・native・wasm・js）"
Ok("907c38532a13cc3ce0fae9cca774e7fb89128d02c35957b01aea77")
Ok(Ok("東京 21.5"))
Err("AES-GCM authentication failed")
```

## 背景

`std.crypto`（HMAC-SHA256・HMAC-SHA512、HKDF-SHA256、AES-256-GCM、Ed25519、PBKDF2-HMAC-SHA256）は、[ADR 0182](0182-aot-crypto.md) でネイティブと WASM に広げたが、JavaScript ではビルド時に呼び出し位置の `SHK-B001` になっていた。ADR 0182 は、ブラウザの Web Crypto API が非同期で、同期の関数である `std.crypto` にそのまま当てはまらないことを理由に挙げていた。

## 決定

- `crypto.mjs` が、Node.js の `node:crypto`（OpenSSL）の同期の API で `std.crypto` を実装する。`node:crypto` は `process.getBuiltinModule` で最初の呼び出しのときに取り出す。モジュールの読み込みだけでは `node:crypto` を求めないので、`std.crypto` を使うモジュールもブラウザで読み込める。
- 入力の検査と文言はインタープリターの `crypto.rs` と同じ順序・同じ文字列にする。長さを先に、次に各バイトを調べる。長さの範囲（鍵 32 バイト、nonce 12 バイト、データ 64 KiB、AES-GCM の平文は 65,520 バイトまで、タグ 16 バイト、HKDF の出力 1〜8160 バイト、パスワード 1〜1024 バイト、ソルト 16 バイト）、`byte outside 0..255`、`invalid cryptographic input length`、`AES-GCM authentication failed`、`expected HKDF output length in 1..8160` が同じになる。
- アルゴリズムはすべて決定的なので、出力のバイト列はインタープリターと同じである。
  - **HKDF**: Node の `hkdfSync` は `info` を 1024 バイトまでしか受け付けないが、インタープリターは 64 KiB まで受け付ける。RFC 5869 の抽出と展開を `node:crypto` の HMAC-SHA256 で組み立てる。暗号の基本操作は自前で書かない。
  - **Ed25519**: 公開鍵の導出と署名は、シードを RFC 8410 の DER（PKCS #8）で包んで `node:crypto` に渡す。検証は `node:crypto` を使わず、`crypto.mjs` の BigInt による実装で行う。OpenSSL は位数の小さい点などの扱いが版によって異なり、Node.js 24 ではインタープリターが `Ok(true)` とする署名の一部を拒否したためである。
    - 検証の手順は aws-lc と ed25519-dalek と同じ、補因子を掛けない RFC 8032 の検証にする。`s` が群の位数未満であること、公開鍵が曲線上の点に復元できること、`[s]B - [k]A` の符号化が `R` とバイト単位で一致することを確かめる。
    - その前に、ADR 0182 と同じく y 座標が p 以上の公開鍵と、x = 0 なのに符号ビットが立った公開鍵を拒否して `Ok(false)` にする。
    - 位数の小さい 8 点と非正準の点を公開鍵と `R` の両方に、`s` に 0・1・L-1・L・L+1 を組み合わせた 1,280 件で、インタープリター・JavaScript・ネイティブの結果が一致することを確かめた。
  - **検証**: `hmac_*_verify` と `password_verify` は全体を計算してから `timingSafeEqual` で比べる。
- 一時的な鍵とバイト列は使った後に 0 で埋める。利用者の値は通常の配列のままである。
- 生成コードは `Crypto.*` の呼び出しを `cryptoOp` に下ろし、それが残ったモジュールにだけ `crypto.mjs` を加える。

## 対象外とした項目

- **ブラウザと Playground**: Web Crypto API は非同期で `std.crypto` の同期の関数に当てはまらないので、`node:crypto` のない環境では最初の呼び出しが実行時の `SHK-B001: std.crypto requires node:crypto` で止まる。Playground はインタープリターの WASM ビルドで、従来どおり `SHK-B001` である。
- **`Random.bytes`**: JavaScript では従来どおり。

## 互換性

- `std.crypto` を使うプログラムが Node.js で動く JavaScript の出力でビルド・実行でき、インタープリターと同じ結果になる。従来は `SHK-B001` だった。
- インタープリター・ネイティブ・WASM の動作は変わらない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `tests/conformance/crypto.shiki`（ADR 0182 の照合）を `crates/shiki-cli/tests/javascript.rs` の JavaScript の照合に加える。RFC 4231 の鍵、HKDF の長さの上限、正準でない Ed25519 の公開鍵、位数の小さい点、`s` が L 以上の署名、PBKDF2 を含む。
- 1024 バイトを超える `info` と 64 KiB の `info` の HKDF、各引数の長さと範囲の誤り、AES-GCM の平文と追加認証データの上限は、インタープリターと JavaScript の出力を比べて確かめた。
