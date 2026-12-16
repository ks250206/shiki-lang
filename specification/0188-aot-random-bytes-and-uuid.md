# ADR 0188 — ネイティブと WASM の AOT で `Random.bytes` と `Uuid.v4` を使う

採用。対象はネイティブ AOT と WASM AOT の完全なランタイム（Cargo の機能 `entropy`）、AOT の lowering、`shiki run --target native|wasm` の `--policy`、WASM の実行に使う Node.js のランナー。言語の意味、構文、予約語、演算子、prelude の名前、インタープリター、JavaScript、Playground は変えない。Issue #221 の「JS・native・wasm で使えない std を順に移植する」のうち、[ADR 0182](0182-aot-crypto.md) と [ADR 0183](0183-aot-files-and-task-handlers.md) が残した OS の乱数に対応する。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Random, Console } {
  println((await Random.bytes(32)).map(fn(b: Array[Int]) { b.len() }))
  println(await Random.bytes(65537))
  println((await Uuid.v4()).map(fn(u: String) { u.len() }))
  Ok(())
}
```

```text title="実行結果（interpreter・native・wasm、random を許可したポリシー）"
Ok(32)
Err("expected a random byte count of 0..65536")
Ok(36)
```

## 背景

`Random.bytes(n)` と `Uuid.v4()` は OS の乱数を使うホスト操作で、インタープリターではポリシーの `"random": true` で許可する。ネイティブと WASM には許可を渡す方法がなかったので、`std.crypto` の鍵や nonce を作る `Random.bytes` は `SHK-B001` だった。ADR 0183 で、ハンドラーが囲むタスクの式に直接書いた場合だけ受け付けるようにしたが、ハンドラーが囲む非同期関数の中の呼び出しは `SHK-B001` のままだった。

## 決定

### 乱数

- ネイティブでは OS の乱数を、WASM では WASI の `random_get` を、`getrandom` クレート（0.2）で読む。ランタイムの `Cargo.lock` にすでにあるクレートで、新たに取得するクレートはない。
- 結果と文言はインタープリターと同じにする。許可がなければ個数を調べる前に `Err("permission denied: Random.bytes")`（`Uuid.v4` も同じ）。個数が 0〜65536 の外なら `Err("expected a random byte count of 0..65536")`。OS が乱数を返せなければ `Err("OS entropy unavailable")`。
- `Uuid.v4` は 16 バイトの乱数にバージョン 4 と RFC 4122 の variant のビットを立て、小文字の 8-4-4-4-12 の形にする（インタープリターの `uuid` クレートと同じ）。
- 乱数のバイト列は値にした後、作業用のバッファーを 0 で埋める。

### 許可

- ネイティブの実行ファイルと WASM のモジュールは、ADR 0183 のファイルの権限と同じく `program --policy FILE --` の `"random"` を起動時に読む。値は真偽値で、ほかの型や読めないファイルは `error: invalid policy: …` を出して終了コード 2 で終わる。ポリシーがなければすべての取り出しを拒否する。
- `shiki run --target native` は `random` をファイルの権限と並べて受け付ける。`shiki run --target wasm --policy FILE` を新たに受け付け、読むキーは `random` だけにする。ほかのキーは実行前に `SHK-I005: invalid policy: WASM programs take only random, not read_root` などで止まる（ADR 0183 と同じく、黙って無視しない）。ネイティブの文言も `random` を加えて `native programs take only files, read_root, create_root, modify_root, file_limit and random, not …` になる。
- WASM のランナーは、ポリシーのあるディレクトリだけを `/policy` として WASI に見せ、モジュールに `--policy /policy/<名前> --` を渡す。WASM のプログラムにはファイル操作がない（ADR 0183）ので、そのディレクトリはポリシーを読むためだけに使われる。
- 許可を読むコードと `getrandom` は、ハンドラーの外で `Random.bytes` か `Uuid.v4` を呼ぶプログラムにだけリンクする（Cargo の機能 `entropy`）。ほかの機能と同じく、オフラインでは事前に `shiki runtime fetch` が要る。

### ハンドラー

`Random.handle` が囲むタスクの式に直接書いた呼び出しは、ADR 0183 のとおりハンドラーだけが答え、`entropy` を必要としない。それ以外の呼び出しは、タスクの開始時にハンドラーの表を見て、ハンドラーがあればコールバックを、なければ OS の乱数を使う。ハンドラーが囲む非同期関数の中の `Random.bytes` と `Uuid.v4` も、インタープリターと同じくハンドラーが答える（従来は `SHK-B001`）。差し替えた結果の検査（個数、バイトの範囲）は ADR 0183 と同じである。

## 対象外とした項目

- **JavaScript と Playground**: 従来どおり。JavaScript の `Random.bytes` は別の作業で扱い、Playground にはポリシーがない。
- **`Http.get`・`Http.request`・`Db.handle`**: ネイティブと WASM に実装がないので、ADR 0183 のとおり。

## 互換性

- `Random.bytes` と `Uuid.v4` を使うプログラムが `--target native` と `--target wasm` でビルドでき、許可の有無・上限・文言がインタープリターと同じになる。従来は `SHK-B001` だった。
- `shiki run --target native` で `random` を含むポリシーが通るようになり、ほかのキーを拒否する `SHK-I005` の文言が変わる。
- インタープリターの動作は変わらない。`shiki compat --against specification/edition-2026.json` の結果も変わらない。

## 試験

- `crates/shiki-cli/tests/fixtures/random.shiki` を `backends.rs` の `native_and_wasm_random_grants_match_the_interpreter` で、許可あり・空のポリシー・ポリシーなしの 3 通りについて、ネイティブと WASM の標準出力・標準エラー・終了コードをインタープリターと比べる。許可がないときの拒否、個数の範囲、`Uuid.v4` の長さ・バージョン・variant・区切り、2 回の取り出しが異なること、バイトの範囲、ハンドラーが囲む非同期関数の中の呼び出しと `Task.join`、差し替えた結果の検査を含む。WASM のポリシーのファイルの権限のキーと、真偽値でない `random` の `SHK-I005` も確かめる。
