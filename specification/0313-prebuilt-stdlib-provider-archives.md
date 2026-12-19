# ADR 0313 — 拡張標準ライブラリの事前ビルドアーカイブと C/Wasm ABI

- **状態** 採用
- **日付** 2026-12-19
- **対象** [#534](https://github.com/ks250206/shiki-lang/issues/534)（#531 の 7.2）

## 分離とビルド

外部クレートを使う演算を `shiki-providers` に集約し、ターゲットごとに一度ビルドする。
`shiki-rt` はプロバイダにも外部クレートにも依存しない。コンパイラのリンク処理と
配布物への組み込みは #535 で扱う。依存バージョンはワークスペースの Cargo.lock に固定する。

```sh
cargo build --release --locked -p shiki-providers
cargo build --release --locked -p shiki-providers --target wasm32-wasip1
cargo build --release --locked -p shiki-providers --no-default-features --features pattern,binary
cargo test --release --locked -p shiki-providers
cargo tree --locked -p shiki-rt
```

既定と `--all-features` は下記の全 8 分野を含む。各分野は同名の feature と独立した
モジュールを持つ。成果物は release ディレクトリの `libshiki_providers.a`（MSVC は
`shiki_providers.lib`）と Rust 用 rlib。WASI 版は `target/wasm32-wasip1/release/` に置く。
Wasm オブジェクトのアーカイブは WASI Preview 1 の libc と最終リンクし、同じ線形メモリを使う。
時刻と乱数種は呼び出し側が渡す。IANA データは jiff の tzdb-bundle-always で同梱する。

## ABI v1

[公開ヘッダ](../crates/shiki-providers/include/shiki_providers.h) と
[C99 の使用例](../crates/shiki-providers/tests/client.c) を参照。
`shiki_provider_v1_abi_version()` が `SHIKI_PROVIDER_ABI_VERSION`（1）と一致することを確認する。
互換性を壊す変更は別のバージョン接頭辞を使う。

- `shiki_provider_v1_<分野>(inputs, count, out)` は uint32_t を返す。先頭要素は操作名、
  残りは下表の順の引数。count は操作名を含む 1〜5。各要素は先頭ポインタと size_t の
  バイト長。wasm32 ではそれぞれ 32 bit で、ポインタは線形メモリ内のオフセット。
  文字列は終端 NUL なしの UTF-8、数値は十進文字列、真偽値の結果は 1 バイトの 0 または 1。
- 入力配列とデータは呼び出し中のみ借用する。長さ 0 のデータには NULL を使える。
  呼び出し側が整列した有効な領域と、入力に重ならない書き込み可能な出力記述子を用意する。
  未解放の記述子を上書きしない。任意の不正ポインタの検出は保証しない。
- 0 は成功。結果のバイト列は同じアーカイブの `shiki_provider_v1_free(out)` で一度だけ解放する。
  ポインタと長さを変更したり、コピーを二重解放したりしない。空の結果と解放後は (NULL, 0)。
  crypto 有効時は解放前に結果を消去する。入力の秘密情報は呼び出し側が消去する。
- 1 は引数・データ・演算のエラー、2 は catch_unwind が捕捉した panic。失敗時は出力を空にする。
  panic=abort の WASI、メモリ不足やスタック枯渇による異常終了は捕捉できない。

## 操作と結果

括弧内は操作名に続く入力。暗号・圧縮・画像のデータは生バイト列。

| 分野 | 操作と意味 |
| --- | --- |
| crypto | `sha256/sha384/sha512(message)`、`hmac_sha256/hmac_sha512(key,message)` はダイジェストを返す。HMAC の `_verify` は末尾にタグを取り真偽値を返す。 |
| crypto | `hkdf_sha256(ikm,salt,info,length)` は 1〜8160 バイト。`pbkdf2_sha256(password,salt,rounds)` は HMAC-SHA256 を 1〜10000000 回適用して 32 バイトを返す。std.crypto のパスワード用は 600000 回。 |
| crypto | `aes256gcm_seal/open(key,nonce,aad,data)` は 32 バイト鍵と 12 バイト nonce を使う。暗号文末尾に 16 バイトタグを置く。認証失敗はエラー。同じ鍵で暗号化するたびに異なる nonce を渡す。 |
| crypto | `ed25519_keypair(seed)` は安全な乱数から得た 32 バイト種と公開鍵を連結する。`ed25519_public(seed)` は公開鍵のみ。`ed25519_sign(seed,message)` は 64 バイト署名、`ed25519_verify(public,message,signature)` は厳格検証の真偽値。 |
| pattern | `compile(pattern)` は検証済みの式を返し、スレッドごとに直近のコンパイル結果を保持する。`is_match/find/find_all/captures/split(pattern,text)` は順に真偽値、半開 UTF-8 バイト範囲 [start,end]、範囲列、全体を先頭とする捕捉範囲列、文字列列。真偽値以外は JSON。find・captures の不一致と未参加グループは null。 |
| pattern | `replace/replace_all(pattern,text,replacement)` は最初または全一致をリテラル置換。各入力と置換結果は 16 MiB まで。find_all と split は 65536 要素まで。 |
| calendar | `parse(rfc3339)` と `format(ms)` は Unix ミリ秒と UTC 文字列を相互変換。`zone(name)` は IANA 名。`to_timestamp(name,civil)` と `to_civil(name,ms)` はオフセットなしの ISO 日時を扱う。夏時間の空白・重複はエラー。`offset(name,ms)` は秒、`next_transition/previous_transition(name,ms)` は直後・直前の遷移時刻（ミリ秒）。該当なしはエラー。 |
| compress | gzip・zlib・deflate 各接頭辞に `_compress(data)` または `_decompress(data,limit)` を付ける。出力上限は 64 MiB。展開時は 1〜67108864 バイトの指定上限を超えたら部分結果も返さない。 |
| raster | `dimensions(data)` は空白区切りの幅と高さ。`decode(data)` は PNG/JPEG を行優先 RGBA8 に変換。`png/jpeg(width,height,rgba)` は最大 16777216 画素。JPEG は品質 90、アルファを破棄する。 |
| exact | `parse/format(kind,x)` は正規化、`add/sub/mul/div/compare(kind,x,y)` は算術または比較（-1、0、1）。kind は bigint、rational（整数または分子/分母）、decimal。整数除算はゼロ方向に丸め、小数は小数点以下 1024 桁以内の有限小数のみ。ゼロ除算はエラー。 |
| formats | `parse(format,text)` は json・toml・yaml を共通の JSON 値に変換する。キーを再帰的にソートした空白なしの UTF-8 JSON を用いる。`serialize(format,json)` は逆方向。対象形式で表現できる値を使う。コメントや元のレイアウトは保持しない。 |
| binary | `encode(label,text)` と `decode(label,bytes)` は encoding_rs のラベルを使用。UTF-8、Shift_JIS、EUC-JP、ISO-2022-JP、UTF-16LE/BE、Windows-1252 など。BOM の付加・除去や不正データの置換は行わない。 |

## リンク検証

全分野への参照をまとめた登録表を置かず、使う分野のシンボルだけを参照する。
アーカイブ全体の強制ロードを避け、Linux は `-Wl,--gc-sections`、macOS は
`-Wl,-dead_strip`、MSVC は `/OPT:REF` を使用する。
Linux/macOS のテストでは C99 から全分野を呼び出し、binary だけの実行ファイルから他の
7 分野が消えることを確認する。空の main では nm で v1 シンボルが 0 件、アーカイブの
有無によるサイズ差が 4096 バイト以内であることを確認する。rustup に wasm32-wasip1 が
インストール済みなら同じテストスイートで WASI アーカイブもビルドする。
