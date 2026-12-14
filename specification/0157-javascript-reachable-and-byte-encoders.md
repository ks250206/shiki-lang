# ADR 0157 — JavaScript で `Array.reachable` と std.bytes の符号化を使えるようにする

採用。`--target js` が対応する標準ライブラリを広げる。ほかのターゲットの結果と診断は変えない。

## 背景

#221 では、JavaScript でビルドできない標準ライブラリの機能が多数報告された。`Array.reachable` と、`std.bytes` の `base64url`・`from_base64url`・`to_latin1`・`to_windows1252`・`to_shift_jis` は、ビルド時に `SHK-B001` になっていた。これらはホストの機能に頼らず、実行時の数十行で同じ結果を返せる。

## 決定

- `values.reachable(links, roots)` を JavaScript の実行時で実装する。検査の順序とメッセージ（`expected one adjacency list per value`、`graph node limit exceeded`、`graph edge limit exceeded`、`graph index out of range`、`graph root limit exceeded`）と、65,536 個の要素・始点と 262,144 本の矢印の上限は graph.rs と同じである。
- `Bytes.base64url` は URL 用の文字（`-` と `_`）でパディングなしに符号化する。`Bytes.from_base64url` は、ほかの文字、パディング、長さが 4 で割って 1 余る入力、使わないビットが 0 でない入力を `Err("invalid base64url")` にする。いずれもネイティブの `base64` クレート（`URL_SAFE_NO_PAD`）と同じ規則である。
- `Bytes.to_latin1` は U+00FF を超える文字を `Err("character outside Latin-1")` にする。
- `Bytes.to_windows1252` と `Bytes.to_shift_jis` は WHATWG Encoding Standard の符号化器（ネイティブの `encoding_rs` と同じ）に従う。表は JavaScript の `TextDecoder` で各バイト列を復号して逆向きに作る。各文字は最初のバイト列に対応させ、Shift_JIS では NEC が選んだ IBM 拡張の重複（ポインター 8272〜8835）と外字の領域を除く。`U+00A5`・`U+203E`・半角カナ・`U+2212` の扱いも標準どおりである。表せない文字は `Err("character outside Windows-1252")`・`Err("character outside Shift_JIS")` になる。
- `Json`・`Csv`・`Toml`・`Yaml` の型付きの変換、`Task.timeout`・`Task.select`、`Channel`、`std.exact`、自動微分などは引き続き対象外で、ビルド時に呼び出し位置の `SHK-B001` になる。

## 影響

これらの関数を使うプログラムが JavaScript でもビルドでき、ほかのターゲットと同じ結果になる。

## 試験

`tests/conformance/js-std-additions.shiki` は、Shift_JIS のすべての 2 バイトの組と Windows-1252 の上位 128 バイトを復号して符号化し直した結果、表せない文字、base64url の不正な入力、`reachable` の成功と各エラーを調べる。差分テストと `javascript.rs` の比較で、全ターゲットの出力がインタプリタと一致することを確かめる。
