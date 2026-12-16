# ADR 0182 — ネイティブと WASM の AOT で `std.crypto` を使う

採用。対象はネイティブ AOT と WASM AOT のランタイム（Cargo の機能 `crypto`）。言語の意味、構文、予約語、演算子、prelude の名前、インタープリター、JavaScript、Playground は変えない。Issue #221 の「native と wasm で使えない：`std.crypto`（AES-GCM）」に対応する。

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

```text title="実行結果（interpreter・native・wasm）"
Ok("907c38532a13cc3ce0fae9cca774e7fb89128d02c35957b01aea77")
Ok(Ok("東京 21.5"))
Err("AES-GCM authentication failed")
```

## 背景

`std.crypto`（HMAC-SHA256・HMAC-SHA512、HKDF-SHA256、AES-256-GCM、Ed25519、PBKDF2-HMAC-SHA256）はインタープリターだけにあり、`--target native` と `--target wasm` ではプログラムが `std.crypto` を取り込むだけで `SHK-B001: std.crypto requires the native interpreter` になった。インタープリターの実装は aws-lc（C とアセンブリ）で、WASI 向けにはビルドできない。

## 決定

- 生成コードのランタイムに `standard/crypto_portable.rs` を加え、Cargo の機能 `crypto` で RustCrypto のクレート（`aes-gcm` 0.10、`hmac` 0.12、`hkdf` 0.12、`pbkdf2` 0.12、`ed25519-dalek` 3、`sha2` 0.10、`zeroize`）を使う。`ed25519-dalek` は 3 を使う。2 が依存する `curve25519-dalek` 4.1.3 には RUSTSEC-2026-0620（AVX-512 のバックエンドのスカラー倍算の誤り）があり、修正済みの 5.1 を使うのは 3 だけだからである。いずれも定数時間の実装を持つ純粋な Rust のクレートで、ネイティブと `wasm32-wasip1` の両方でビルドできる。暗号の実装を自前で書くことはしない。
- 入力の検査と文言はインタープリターの `crypto.rs` と同じ順序・同じ文字列にする。長さの範囲（鍵 32 バイト、nonce 12 バイト、データ 64 KiB、タグ 16 バイト、HKDF の出力 1〜8160 バイト、パスワード 1〜1024 バイト、ソルト 16 バイト）、`byte outside 0..255`、`invalid cryptographic input length`、`AES-GCM authentication failed`、`expected HKDF output length in 1..8160` が同じになる。
- アルゴリズムはすべて決定的なので、出力のバイト列はインタープリターと同じである（Ed25519 の署名も RFC 8032 の決定的な署名）。
- **Ed25519 の検証**: aws-lc は、y 座標が p = 2^255 − 19 以上の公開鍵と、x = 0 なのに符号ビットが立った公開鍵（RFC 8032 §5.1.3 の復号の失敗）を拒否するが、`ed25519-dalek` の復号はこれらを受け付ける。検証の前にこの 2 つを拒否し、インタープリターと同じ `Ok(false)` にする。位数の小さい点は aws-lc も受け付けるので、`verify_strict` ではなく通常の `verify` を使う。`s` が L 以上の署名はどちらも拒否する。
- `ed25519_verify` と `password_verify` の比較は、早く抜けない比較（HMAC は `verify_slice`、PBKDF2 は全バイトの排他的論理和）で行う。
- 生成コードの Cargo のビルドは最適化なしなので、PBKDF2 の 600,000 回の反復が遅くならないよう、`sha2`・`aes`・`ghash`・`polyval`・`curve25519-dalek` だけ `opt-level = 3` でビルドする。
- `std.crypto` を使うプログラムは Cargo でビルドする（ほかの機能付きの標準モジュールと同じ）。オフラインでは事前に `shiki runtime fetch` が要る。

## 対象外とした項目

- **JavaScript と Playground**: 従来どおり `SHK-B001`。JavaScript の Web Crypto API は非同期で、同期の関数である `std.crypto` にそのまま当てはまらない。 JavaScript は [ADR 0187](0187-javascript-crypto.md) で Node.js の `node:crypto` を使って対応した。
- **`Random.bytes`**: OS の乱数はポリシーの許可が要るホスト操作で、ネイティブと WASM には許可を渡す方法がないので、従来どおり `SHK-B001`。鍵や nonce は引数で渡す。[ADR 0188](0188-aot-random-bytes-and-uuid.md) でポリシーの `random` による許可とともに対応した。

## 互換性

- `std.crypto` を使うプログラムが `--target native` と `--target wasm` でビルドでき、インタープリターと同じ結果になる。従来は `SHK-B001` だった。
- ランタイムの `Cargo.lock` にクレートが加わる。`shiki runtime fetch` で取得するクレートが増える。
- ADR 0030 のとおり、ランタイムの依存は監査対象のワークスペースのロックと名前・版・配布元・チェックサムが一致しなければならない（`scripts/audit.py`）。そのため RustCrypto のクレートを `shiki-cli` の開発用の依存にも加え、ランタイムの `Cargo.lock` はワークスペースの `Cargo.lock` から必要な分だけを残して作り直した。`crates/shiki-cli/tests/runtime_crypto.rs` は、これらのクレートとインタープリターの aws-lc が AES-256-GCM・HMAC・HKDF・PBKDF2・Ed25519 で同じ結果を出すことを確かめる。
- インタープリターの動作は変わらない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `tests/conformance/crypto.shiki`（インタープリター、ネイティブ、WASM で照合）: AES-256-GCM の 0〜1000 バイトの暗号化と復号、改ざんと短い暗号文、各引数の長さと範囲の誤り、64 KiB の上限、HMAC-SHA256・HMAC-SHA512 の署名と検証（RFC 4231 の鍵を含む）、HKDF の長さ 1・32・42・8160 と範囲外、空のソルト、Ed25519 の公開鍵・署名・検証、正準でない公開鍵（y ≥ p、x = 0 の負号）、位数の小さい点、`s` が L 以上の署名、PBKDF2 の導出と検証。
