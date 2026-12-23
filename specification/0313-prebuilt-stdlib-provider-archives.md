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

既定と `--all-features` は下記の全 9 分野を含む。各分野は同名の feature と独立した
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
  残りは下表の順の引数。count は操作名を含む 1〜8（`SHIKI_PROVIDER_MAX_INPUTS`）。各要素は先頭ポインタと size_t の
  バイト長。wasm32 ではそれぞれ 32 bit で、ポインタは線形メモリ内のオフセット。
  文字列は終端 NUL なしの UTF-8、数値は十進文字列、真偽値の結果は 1 バイトの 0 または 1。
- 入力配列とデータは呼び出し中のみ借用する。長さ 0 のデータには NULL を使える。
  呼び出し側が整列した有効な領域と、入力に重ならない書き込み可能な出力記述子を用意する。
  未解放の記述子を上書きしない。任意の不正ポインタの検出は保証しない。
- 0 は成功。結果のバイト列は同じアーカイブの `shiki_provider_v1_free(out)` で一度だけ解放する。
  ポインタと長さを変更したり、コピーを二重解放したりしない。空の結果と解放後は (NULL, 0)。
  crypto 有効時は解放前に結果を消去し、返却時に再確保が必要な一時バッファも空き容量を含めて消去する。入力の秘密情報は呼び出し側が消去する。
- 1 は引数・データ・演算のエラー、2 は catch_unwind が捕捉した panic。失敗時は出力を空にする。
  panic=abort の WASI、メモリ不足やスタック枯渇による異常終了は捕捉できない。

## 操作と結果

括弧内は操作名に続く入力。暗号・圧縮・画像のデータは生バイト列。

| 分野 | 操作と意味 |
| --- | --- |
| crypto | `sha256/sha384/sha512(message)`、`hmac_sha256/hmac_sha512(key,message)` はダイジェストを返す。HMAC の `_verify` は末尾にタグを取り真偽値を返す。 |
| crypto | `hkdf_sha256(ikm,salt,info,length)` は 1〜8160 バイト。`pbkdf2_sha256(password,salt,rounds)` は HMAC-SHA256 を 1〜10000000 回適用して 32 バイトを返す。std.crypto のパスワード用は 600000 回。 |
| crypto | `aes256gcm_seal/open(key,nonce,aad,data)` は 32 バイト鍵と 12 バイト nonce を使う。暗号文末尾に 16 バイトタグを置く。認証失敗はエラー。同じ鍵で暗号化するたびに異なる nonce を渡す。 |
| crypto | `ed25519_keypair(seed)` は安全な乱数から得た 32 バイト種と公開鍵を連結する。`ed25519_public(seed)` は公開鍵のみ。`ed25519_sign(seed,message)` は 64 バイト署名、`ed25519_verify(public,message,signature)` は厳格検証の真偽値。`ed25519_verify_portable` は ADR 0182 の規則（位数の小さい点を受け付ける）で検証し、`std.crypto` が使う（ADR 0362）。 |
| pattern | `compile(pattern)` は検証済みの式を返し、スレッドごとに直近のコンパイル結果を保持する。`is_match/find/find_all/captures/split(pattern,text)` は順に真偽値、半開 UTF-8 バイト範囲 [start,end]、範囲列、全体を先頭とする捕捉範囲列、文字列列。真偽値以外は JSON。find・captures の不一致と未参加グループは null。 |
| pattern | `escape(literal)` は正規表現の特殊文字をエスケープした UTF-8 文字列を返す。入力・出力ともに 16 MiB まで。`capture(pattern,text,group)` は最初の一致の指定グループの UTF-8 バイト範囲を JSON で返す。group は十進数で、0 は一致全体。不一致・未参加は null、範囲外の番号は一致の有無によらずエラー。 |
| pattern | `capture_names(pattern)` はグループ番号順の JSON 配列（無名は null）。`captures/captures_all(pattern,text[,name])` は最初の一致または全一致の捕捉範囲を返す。名前指定時はその範囲だけを返し、未知の名前はエラー。`segments(pattern,text)` は JSON の `[[[直前の文字列,捕捉範囲列],…],末尾の文字列]`。検索は毎回同じ全文上で行う。 |
| pattern | `replace/replace_all(pattern,text,replacement)` は最初または全一致をリテラル置換。`replace_expand/replace_all_expand` は `$1`、`$name`、`${name}`、`$$` を展開し、未知のグループはエラー。式は 1024 バイトまで。通常のコンパイルが失敗した場合のみ、反復指定以外の波括弧をリテラルとして再試行する（ADR 0222）。対象・置換文字列と置換結果は各 16 MiB まで。反復検索はインタプリタと同じ 1048576 一致、split は 1048577 要素まで。位置を並べる captures_all・segments の出力は 256 MiB まで。wasm では 65536 一致、65537 要素、16 MiB（#580）。 |
| calendar | `parse(rfc3339)` と `format(ms)` は Unix ミリ秒と UTC 文字列を相互変換。`zone(name)` は IANA 名。`to_timestamp(name,civil)` と `to_civil(name,ms)` はオフセットなしの ISO 日時を扱う。夏時間の空白・重複はエラー。`offset(name,ms)` は秒、`next_transition/previous_transition(name,ms)` は直後・直前の遷移時刻（ミリ秒）。該当なしはエラー。 |
| calendar | `resolve(civil,name)` は時刻の空白なら `[]`、重複なら昇順の `[ms1,ms2]`、それ以外は `[ms]`。`strftime(ms,name,pattern)` は文字列、`strptime(text,pattern,name)` は resolve と同形式の JSON を返す。明示オフセットまたは Unix 秒は一意。書式は ADR 0144 の 256 バイト以内、解析対象は 1024 バイト以内。ミリ秒未満は負の時刻でも切り下げる。年は 0000〜9999（UTC で −62167219200000〜253402300799999 ms）のうち Jiff が扱える範囲（上限 253402207200999 ms）。 |
| compress | gzip・zlib・deflate 各接頭辞に `_compress(data)` または `_decompress(data,limit)` を付ける。出力上限は 64 MiB。展開時は 1〜67108864 バイトの指定上限を超えたら部分結果も返さない。 |
| raster | `dimensions(data)` は空白区切りの幅と高さ。`decode(data)` は PNG/JPEG を行優先 RGBA8 に変換。各辺 1〜16384、最大 16777216 画素、デコーダの割り当て上限は 64 MiB。`png(width,height,pixels)` と `jpeg(width,height,pixels[,quality])` は長さから RGB8 と RGBA8 を判定。JPEG はアルファを破棄し、品質は 1〜100（既定 75）。 |
| exact | 各引数と結果は 1 MiB まで。bigint・decimal・rational は `parse/format/neg/abs(kind,x)`、`add/sub/mul/div/cmp(kind,x,y)` に対応。cmp（別名 compare）は −1、0、1 を返す。ゼロ除算はエラー。整数は符号省略可の ASCII 数字列、小数点の両側には数字が必要。 |
| exact | `rem/gcd/pow(bigint,x,y)`、`isqrt(bigint,x)`。除算はゼロ方向へ丸める。指数は非負の i64。累乗の前に結果のビット数の下限を検査する。 |
| exact | `bigint-le` は `bigint` と同じ演算を持つ内部転送形式。`parse` の入力・`format` の出力・指数は十進文字列。中間値は i64 範囲内なら正規十進表記、範囲外なら符号 1 バイト（正 0・負 1）と絶対値のリトルエンディアン u64 列（下位から）。上限は符号を含む十進表記で判定する。 |
| exact | `error(op,kind,...)` は失敗した演算の診断文字列を UTF-8 で返す。元の呼び出しが成功する場合はエラー。 |
| exact | decimal は末尾の 0 も保持する。加減算の小数桁数は両項の最大、乗算は和。`round(decimal,x,scale,mode)`、`div(decimal,x,y,scale,mode)` の scale は 0〜1024。指定なしの除算は 1024 桁以内で割り切れる場合だけ成功。mode は `toward_zero`、`floor`、`ceil`、`half_even`。 |
| exact | rational は整数または整数同士の分数を既約化し、分母を正にする。`numer/denom(rational,x)` は分子・分母。`to_decimal(kind,x,scale,mode)` と `to_bigfloat(kind,x,bits,mode)` は rational・decimal・bigfloat から変換。 |
| exact | `parse/format(bigfloat,x,bits,mode)`、`add/sub/mul/div(bigfloat,x,y,bits,mode)`、`cmp(bigfloat,x,y)`。精度 2〜4096 ビット、入力 16384 バイト以内、十進指数 ±8192 以内。丸め後の二進指数は −8192〜8191。結果は正確な十進表記。 |
| exact | `new(interval,lo,hi)`、`add/sub/mul/div(interval,lo1,hi1,lo2,hi2)` は有限の binary64 端点を取り、外向きに丸めた JSON 配列 `[lo,hi]` を返す。逆順の端点、0 を含む除数区間、有限値で囲めない結果はエラー。 |
| formats | `parse(format,text)` は json・toml・yaml を共通の JSON 値に変換する。キーを再帰的にソートした空白なしの UTF-8 JSON を用いる。`serialize(format,json)` は逆方向。対象形式で表現できる値を使う。入力・出力は各 4 MiB まで。YAML は単一文書、深さ 48、262144 ノードまで。アンカー・別名・マージキー・非有限数を拒否。TOML は非有限数と日時型を拒否し、日時は引用符付き文字列で渡す。コメントや元のレイアウトは保持しない。 |
| formats | Stage 2 の静的型付きコーデック（#584）向けに `decode_toml(text)`、`encode_toml(json)`、`decode_yaml(text[,hint])`、`encode_yaml(json)` を提供する。返り値の先頭バイトは `0`（成功・UTF-8 ペイロード）または `1`（診断文字列）で、入力・出力上限（4 MiB）とエラー文言をインタプリタと一致させる。`decode_yaml` の省略可能な `hint` はコンパイル時に生成したスキーマ JSON で、`String` フィールドの引用符なしスカラーをそのまま文字列として保持する。ABI v1 の呼び出し規約とデッドストリップ条件は変わらない。 |
| binary | `encode(label,text)` と `decode(label,bytes)` は encoding_rs のラベルを使用。UTF-8、Shift_JIS、EUC-JP、ISO-2022-JP、UTF-16LE/BE、Windows-1252 など。BOM の付加・除去や不正データの置換は行わない。 |
| binary | `std.bytes` 用に `latin1-strict`（C1 制御文字を保持）、`base64`（パディングあり）、`base64url`（パディングなし）、`f32be`、`f32le`、`f64be`、`f64le` にも対応。`encode` は文字列をバイト列に、`decode` はバイト列を文字列に変換する。浮動小数点数は十進文字列と IEEE 754 バイト列を相互変換する。 |
| science | 引数は 1 つのパケット。数値は little-endian の i64 または F64 のビット列、真偽値は 1 バイト、文字列・バイト列・配列は u64 の長さに続けて並べる。型は操作ごとに固定。結果の先頭は 0（Ok）または 1（Err と理由の文字列）。不正なパケットと未知の操作はエラー。 |
| science | `SciFormat.*` は TIFF・Parquet・NetCDF の変換と、Zarr の数値列と dtype の変換。`Random.*` は種を受け取る再現可能な乱数と分布。`Digest.init/update/finish` は逐次ハッシュ（Issue #583）。インタプリタと同じソースファイルをコンパイルするため、結果とエラーの文言が一致する。 |

## リンク検証

全分野への参照をまとめた登録表を置かず、使う分野のシンボルだけを参照する。
Cargo を介さずにリンクする場合は、呼び出し側のオブジェクト、アーカイブ、システムライブラリの順に指定し、アーカイブ全体の強制ロードを避ける。

| ターゲット | アーカイブとリンクオプション |
| --- | --- |
| Linux | `libshiki_providers.a -Wl,--gc-sections -ldl -lpthread -lm` |
| macOS | `libshiki_providers.a -Wl,-dead_strip`（cc が libSystem をリンクする） |
| Windows MSVC | C ランタイムのコンパイル時に `-fms-runtime-lib=dll`、リンク時に `shiki_providers.lib -Wl,/OPT:REF -Wl,/NODEFAULTLIB:libcmt -lmsvcrt -llegacy_stdio_definitions -lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp -lsynchronization -lbcrypt -ladvapi32` |

Linux/macOS のテストでは C99 から全分野を呼び出し、binary だけの実行ファイルから他の
8 分野が消えることを確認する。空の main では nm で v1 シンボルが 0 件、アーカイブの
有無によるサイズ差が 4096 バイト以内であることを確認する。rustup に wasm32-wasip1 が
インストール済みなら同じテストスイートで WASI アーカイブもビルドする。

## Host Provider アーカイブの配布（#590）

[ADR 0349](0349-host-provider-abi-v2.md) の `shiki-host-providers` は、本 ADR の計算用アーカイブとは
別のファイルにする。ABI の版も分ける。計算だけのプログラムはどちらもリンクせず、`std.crypto` と
`Https` を使うプログラムは両方をリンクする。

`cargo build --release -p shiki-host-providers --no-default-features --features <列>` で作った
アーカイブの大きさ（2026-12-22、x86_64 Linux、`gzip -c` は既定の圧縮率）。

| feature | アーカイブ | gzip |
| --- | ---: | ---: |
| `tasks`（#589 と同じ内容） | 24,038,892 | 6,511,760 |
| `tasks,net` | 28,047,494 | 7,378,272 |
| `tasks,net,websocket` | 29,824,076 | 7,802,560 |
| `tasks,http` | 32,970,824 | 8,386,611 |
| `tasks,sql` | 29,248,834 | 8,178,827 |
| `tasks,tls` | 41,560,072 | 10,773,367 |
| `tasks,https` | 48,706,438 | 12,140,267 |
| `tasks,db` | 50,178,446 | 13,129,262 |
| 既定（すべて） | 58,240,032 | 14,762,994 |

- **決定** 計算用アーカイブと同じく、既定の feature で作った 1 つのアーカイブを配布版の CLI に埋め込む。候補配布物の `lib/shiki/<target>/` にも同じファイルを置き、チェックサムで照合する。feature ごとのアーカイブは配布しない。
- **理由** CLI とアーカイブの版がずれず、CLI の 1 ファイルだけでビルドできる。計算用アーカイブ（62,565,744 バイト）も同じ方式で、片方だけを外に出すと探索と版の照合が別に要る。
- **費用** 埋め込みの分だけ CLI は `tasks` だけのときより約 34 MB（圧縮後は約 8 MB）大きくなる。リンク時の `--gc-sections` は利用者の実行ファイルを小さくするが、**配布物は小さくならない**。`strip --strip-debug` で減るのは 13 % なので使わない。
- **見直す条件** Tier 2 でさらに大きくなるとき、または利用者が CLI の大きさを問題にするときは、`lib/shiki/<target>/` から読む方式に変える。シンボルと ABI の版は変わらない。

Tier 2 を加えたアーカイブの大きさ（2026-12-23、arm64 macOS）。各行は Tier 1 の feature
`tasks,net,http,tls,https,websocket,sql,db` に 1 つだけ足したもの。

| feature | アーカイブ | gzip |
| --- | ---: | ---: |
| Tier 1 のみ | 42,093,216 | 13,570,332 |
| `http2` | 42,080,736 | 13,568,873 |
| `http3` | 45,361,560 | 14,514,890 |
| `eventstore` | 42,113,440 | 13,584,955 |
| `smtp` | 42,267,952 | 13,628,844 |
| `serial` | 42,082,624 | 13,575,956 |
| `rpc` | 42,211,560 | 13,601,511 |
| `webrtc` | 56,030,256 | 17,064,278 |
| `ai` | 43,112,024 | 13,807,087 |
| 既定（すべて） | 60,542,824 | 18,348,262 |

- **影響** 配布版の CLI は約 18 MB（圧縮後は約 5 MB）大きくなる。増加の大半は `webrtc`（str0m）で、次が `http3`（quinn）である。使わないプロトコルは利用者の実行ファイルに入らない（ADR 0349 の表）。
- **判断** 上の見直す条件に当たるが、この変更では埋め込みのままにする。1 ファイルの CLI で全モジュールをビルドできる性質を先に保ち、`lib/shiki/<target>/` から読む方式への移行は配布の変更として別に扱う。
