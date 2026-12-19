# 0291 純粋なアルゴリズムと高階メソッドの Shiki への移行

決定（#455 Phase 4、#489）。Rust と JavaScript に二重に実装されていた純粋な
組み込みの 2 群を、`crates/shiki-syntax/std/` の Shiki 実装に置き換える。

* `WebFormat`（`encode`、`decode`、`query`、`form`、`cookie`）は
  `std/webformat.shiki`。`standard/webform.rs` と `webform.mjs` を削除した。
* `Ident`（`ulid_encode`、`ulid_decode`、`ulid_new`、`ulid_next`、
  `uuid_stamp`、`uuid_name`、`nanoid_step`、`nanoid`）は `std/ident.shiki`。
  `standard/digest.rs` の ULID・UUID・nanoid の部分と `digest.mjs` の
  同じ部分を削除した。Crockford Base32、128 ビットの単調増加、版の刻印、
  nanoid の棄却法だけで、定数時間の処理もエントロピーも含まない。名前
  ベースの UUID は `Digest` の組み込み（`init`、`update`、`finish`）で
  ハッシュする。

インタプリタ、従来のネイティブ・WASI、JavaScript は同じ Shiki のコードを
実行する。高階メソッド（`Iterator.map`、`fold`、`Array.sorted_by_key`
など）と、その他の組み込みは移さない。理由は「Rust に残す組み込み」に分類
して記録する。

## 仕組み

* 暗黙の import。`shiki_syntax::IMPLICIT_MODULES` は名前空間、モジュール、
  公開関数を対応付ける唯一の表で、検査器の `prelude::namespace_members` も
  ここから引く。リンクされるファイルが `WebFormat.f` と書けば、
  `import std.webformat as WebFormat` を最初の使用位置で補う。次の場合は
  補わない。
  * そのモジュール自身、同名の型・関数・定数・型別名を宣言したファイル、
    同名の別名で import したファイル、`import a.{WebFormat}` で同名を
    選んだファイル。
  * ローカル変数や引数の `WebFormat`。構文解析器は従来通り変数を優先して
    `WebFormat.x` をフィールドの参照にする。どこかの `WebFormat.f` が
    モジュールの経路として解析された場合に限り、宣言の解析を終えた後で
    モジュールを読み込む（`Parser::alias_uses`）。どこでも変数ならモジュール
    はリンクされず、`--pipeline core`、`--target jit`、`shiki prove` は
    `WebFormat` を使わない純粋なプログラムとして扱う。モジュールは関数
    だけを公開するので、宣言の解析中に必要としない。関数を呼ぶ `comptime`
    は検査の後に評価する（#450）ので、`comptime { WebFormat.cookie(..) }`
    も従来通り動く。
  明示の `import std.webformat as wf` と共存する。
* REPL。`parse_submission_in` は前の入力が定義した型、関数、定数、束縛と
  関連関数を受け取る。それらと同名の名前空間は別名にせず、`P.new()` は前の
  入力の関連関数を呼ぶ。入力ごとに経路として使った名前空間を
  `Program::implicit` に記録し、`link_implicit` が組み立て済みのセッション
  をそれだけリンクする。モジュールのファイル ID は入力の後に続ける。REPL
  はこれまで通り明示の import を受け付けない。
* 証明。`shiki prove`、`--profile strict`、`--proof-terms` は暗黙の
  モジュールの関数（`shiki_syntax::implicit_member` が名前空間を返す名前）
  を検証対象にも報告にも含めない。組み込みだった頃と同じく、呼び出し側の
  証明責務ではない。
* 診断。未知の名前と非公開の補助関数は、組み込みと同じ
  `unknown name 'WebFormat.encod'; did you mean 'WebFormat.encode'?` に
  なる。`display_name` は `std::webformat::encode` を `WebFormat.encode`
  と表示する。引数の数や型の誤りも従来と同じ文言、位置、JSON になる。
* 呼び出しの深さ。組み込みはフレームを使わなかった。モジュールの関数は
  再帰せず、コールバックも受け取らない。入口で深さを 1 つ戻し、
  `CALL_DEPTH_LIMIT` に数えない。評価器の `invoke_at`、従来の Rust 出力の
  各プロローグ（`_n`、`_sync`、`_p`、`_a`、非同期）、直接経路、JavaScript
  の `enter` が `shiki_syntax::frameless` を使う。深さ 9999 の関数からの
  呼び出しは成功し、10000 の呼び出しは従来通り呼び出し側で `SHK-R005`
  になる。入れ子は最大 6 段で、ホストのスタックの余裕に収まる。
* Cargo の依存。両モジュールが呼ぶ `Bytes.utf8`、`Bytes.from_utf8`、
  `Bytes.from_latin1`、`Bytes.to_latin1` は、外部クレートを使わない
  ランタイムモジュール `standard/bytetext.rs` に分けた。`standard::runtime`
  はこの 4 つを `bytetext` に、残りの `Bytes` を `binary` に振り分ける。
  `bytetext` はランタイムライブラリの `LIBRARY` に入り、Cargo の機能を
  求めない。`Digest` も同じである。`WebFormat`、`Ident`、`import std.url`
  の `runtime_features()` は空で、空の `SHIKI_CACHE_DIR` と `CARGO_HOME`
  でもネイティブと WASI にオフラインでビルドできる。
* バイト数の上限。上限はターゲットごとに異なる（WASI 1 MiB、その他
  16 MiB）。1 MiB 以下はどのターゲットも受け付ける。1 MiB を超える入力
  に限り、入力そのものを `Bytes.utf8`（文字列）または `Bytes.from_latin1`
  （バイト配列）に渡して判定する。どちらも値を写す前に長さを調べるので、
  以前の `BYTE_LIMIT` と同じ境界で同じ文言を返す。判定のための 1 MiB の
  配列は作らない。
* Core IR。両モジュールは `Bytes` と `Digest` の組み込みを呼ぶため、
  Core IR には変換できない。使うプログラムの経路は変わらず、
  `--pipeline auto` では従来の経路を使い、`core` では `SHK-B001` になる。
  将来 `Bytes.*` を Core IR に下ろすときは、`ir/lower.rs` が関数の入口で
  `shiki_syntax::frameless` を見て、Core の各ターゲットでも深さを数えない
  ようにする。そうしないと、深さ 9999 からの `WebFormat.encode` が
  `SHK-R005` になり、他の経路と食い違う。

## 比較

測定環境は Apple M4 Max、macOS 27.2。ほかのセッションが動いており、負荷
平均は 9〜13 だった。遅延は比で読む。確保回数は決定的である。「組み込み」は
移行前の Rust（`cce2061e`）、「旧 Shiki」は最初の Shiki 版（`54d13055`、
WebFormat のみ）、「現在」はこの版である。評価器は 201 回、ネイティブと
JavaScript はプロセス全体を 31 回測った中央値である。

| 群（負荷） | 出力の一致 | 評価器の中央値 組み込み→旧 Shiki→現在 | 評価器の確保回数 組み込み→旧 Shiki→現在 | ネイティブ 組み込み→現在 | JS 組み込み→現在 |
| --- | --- | --- | --- | --- | --- |
| url（`std.url` の encode/decode 各 100 回） | 一致 | 127 → 613 → 618 µs | 1,393 → 5,844 → 5,885 | 3.67 → 3.20 ms | 45.4 → 51.6 ms |
| query（16 組のクエリ 50 回） | 一致 | 147 → 3,200 → 2,522 µs | 3,583 → 34,984 → 32,637 | 3.32 → 4.86 ms | 45.7 → 53.9 ms |
| form（1 KiB の URL 形式と 3 部の multipart 各 10 回） | 一致 | 165 → 3,418 → 2,953 µs | 3,528 → 29,089 → 27,940 | 4.23 → 4.82 ms | 52.5 → 75.9 ms |
| cookie（200 回） | 一致 | 125 → 682 → 718 µs | 1,428 → 3,150 → 3,150 | 4.25 → 4.35 ms | 47.3 → 61.7 ms |
| ulid（`ulid_next` と `ulid_decode` 各 100 回） | 一致 | 107 → — → 1,219 µs | 1,641 → — → 9,555 | 3.85 → 4.35 ms | 48.1 → 61.4 ms |
| uuid（`uuid_name` の v5 と `uuid_stamp` 各 100 回） | 一致 | 174 → — → 937 µs | 2,332 → — → 11,171 | 4.14 → 4.48 ms | 51.4 → 57.6 ms |
| nanoid（21 文字の `nanoid` 100 回） | 一致 | 103 → — → 796 µs | 1,059 → — → 6,887 | 4.29 → 3.64 ms | 49.2 → 52.5 ms |

* 出力の一致。`crates/shiki-cli/tests/fixtures/webformat/corpus.shiki` は
  境界値を試す。空文字列、`%` の後の桁の欠落、不正な UTF-8、256 項目、8192
  バイトの見出し、重複した見出し、Kelvin 記号などである。4 ターゲットの
  出力 121 行は、置き換え前の Rust の出力 `corpus.stdout` とバイト単位で
  一致する。`fixtures/ident/corpus.shiki` は ULID の全 0 と全 1、128 ビット
  を超える先頭、I・L・O・U と小文字、26 文字以外と非 ASCII、48 ビットの
  境界、同じミリ秒の繰り上がりと桁あふれ、UUID の版 0〜9、名前ベースの
  v3・v5、nanoid の 2 文字と 256 文字の字母、重複、長さ 0 と 1025、サロゲート
  対の文字、乱数の不足を試す。4 ターゲットの 90 行は `54d13055` の Rust の
  出力と一致する。`CALL_DEPTH_LIMIT` の前後、REPL、診断も同じテストで確かめる。
  1 MiB と 16 MiB の境界は 4 ターゲットで手動で比べ、一致した。
* 以前の JavaScript だけが異なっていた。`WebFormat.decode("%EF%BB%BFa")`
  の結果から BOM を落としていた。`Ident.nanoid` はサロゲート対の文字を
  UTF-16 の 2 単位と数え、指定より短い ID を返していた。現在は他の
  ターゲットと同じく BOM を保持し、文字を数える。
* 1 MiB の判定用の配列をなくし、`encode` は予約されていない ASCII だけの
  文字列をそのまま返し、`query` は全体を一度だけ上限と照らし、16 進の桁と
  組の分割を関数呼び出しから式に展開した。旧 Shiki と比べて評価器の確保
  回数は query で 6.7%、form で 3.9% 減り、時間は query で 21%、form で
  14% 縮んだ。url と cookie は測定の揺らぎに収まる。
* 評価器の時間は組み込みと比べて 5〜18 倍、確保回数は 2〜9 倍に増える。組み込み
  1 回が数十の評価ステップと配列の生成になるためである。URL の 1 成分、
  ULID・UUID・nanoid の 1 個は数 µs〜十数 µs で処理できる。HTTP の `form`
  の上限 65536 バイトまでの本文なら数 ms で済む。
* ネイティブは Shiki のコードを Rust に変換するため、組み込みとの差は
  プロセスの起動時間（約 3〜4 ms）の揺らぎに収まる。JavaScript はプロセス
  全体で 3〜23 ms 増える。

| 行数（`cce2061e` から） | 削除 | 追加 |
| --- | --- | --- |
| Rust のランタイム（`standard/webform.rs`、`digest.rs` の Ident、`standard.rs` の署名と振り分け） | 490 | 8 |
| Rust のランタイムの分割（`binary.rs` の UTF-8・Latin-1 を `bytetext.rs` へ） | 18 | 65 |
| JavaScript のランタイム（`webform.mjs`、`digest.mjs` の Ident） | 393 | 0 |
| Rust のコード生成（`backend.rs`、`direct.rs`、`lower.rs` の登録と深さ） | 18 | 39 |
| Rust の言語基盤（暗黙の import と遮蔽、REPL、診断、深さと証明の判定） | 29 | 404 |
| Shiki（`std/webformat.shiki` 475 と `std/ident.shiki` 279、空行とコメントを除くと 429 と 235） | 0 | 754 |

アルゴリズムを持つ実装は Rust と JavaScript の 883 行から Shiki の 754 行に
なった。言語基盤は一度だけ必要で、次に移す名前空間は `IMPLICIT_MODULES`
に 1 行足す。深さ、診断、検査器の名前の一覧、証明の除外はこの表から決まる。

## Rust に残す組み込み

| 区分 | 組み込み | Rust に残す理由 |
| --- | --- | --- |
| 受け取り側のメソッド（高階を含む） | `Array`、`String`、`Iterator`、`Option`、`Result`、`Map`、`Set` などのメソッド（`prelude.rs` の `METHODS` にある 326 個の名前、`operations.rs`） | 下記の「高階メソッド」を参照 |
| ホストと効果 | `Console`、`Fs`、`Io`、`Http*`、`WebSocket`、`Dns`、`Tcp`、`Udp`、`Smtp`、`Process`、`Env`、`Clock`、`Sql`/`Db`、`Ai`、`WebRtc`、`Serial`、`Signal`、`Sys`、`Rpc`、`Wit`、`C` | OS とネットワークへのアクセスで、ポリシーと効果の検査を Rust が行う |
| 並行性と状態 | `Task`、`Channel`、`Mutex`、`Semaphore`、`Atomic`、`Cell`、`Gc`、`EventStore` | スケジューラと共有メモリの操作 |
| 暗号と乱数 | `Crypto`、`Hash`、`Digest`、`Uuid`、`Random` | 定数時間の実装と監査済みのクレート、エントロピー源。PRNG の分布はターゲット間でビット単位の一致を保証する。`Ident` は乱数を受け取るだけの純粋な処理なので std.ident に移した |
| バイトと形式 | `Bytes`、`Compress`、`Json`、`Yaml`、`Toml`、`Csv`、`Safetensors`、`SciFormat`、`Raster`、`Plot` | 生のバイト列の大量処理と外部クレートの形式。型付きの codec は検査器が型から展開する。`Bytes` の UTF-8・Latin-1 変換は std.webformat と std.ident の土台で、依存のない `bytetext` に置く |
| 数値計算 | `Linear`、`Cnn`、`Eis`、`Tensor` と SIMD の一括演算、`BigInt`、`BigFloat`、`Rational`、`Decimal`、`Interval` | SIMD、GPU、疎行列の核。浮動小数点の丸め、NaN、`-0.0` をビット単位で固定している。評価器で 5 倍以上遅くなる移行は許容できない |
| 外部データと処理系 | `Calendar`（jiff とタイムゾーンデータベース）、`Regex`（線形時間の正規表現エンジン） | 大きなデータと処理系の保証に依存する |

### 高階メソッド

`map`、`filter`、`fold`、`any`、`all`、`sorted_by_key` などは次の理由で
移さない。

1. Core IR は受け取り側の組み込みメソッドを変換しない（`ir/lower.rs` の
   `builtin method`）。Shiki で書き直しても、Core の 4 ターゲットは実行
   できない。Core にプレリュード関数への振り分けを加えるのは、別の issue
   で扱う。
2. 呼び出しの深さ。`fold` のフレームはコールバックと利用者の再帰の間に
   入る。`CALL_DEPTH_LIMIT` に数えれば、従来より浅い位置で `SHK-R005`
   になる。数えなければ、利用者の再帰 1 段ごとにネイティブのスタックを
   2 段使い、上限に届く前にホストのスタックが尽きうる。WebFormat の方式
   （再帰もコールバックもない関数を数えない）は使えない。
3. 型と診断。検査器は `map` と `fold` ごとに新しい型変数を作る推論と、
   `SHK-T001` の「map is a lazy Iterator method」などの案内を、プレリュードの
   署名表から出す。Shiki のジェネリック関数に移すと文言と位置が変わる。
4. 速度。評価器は反復子の連鎖を融合して走査し（`Pipeline`）、レジスタ VM
   と直接経路がそれを使う。WebFormat と Ident の測定では、評価器で
   5〜18 倍遅くなった。

## 再現手順

```sh
# 4 ターゲットの一致（ネイティブと WASI は rustc と wasm32-wasip1 が必要）
cargo test -p shiki-cli --test suite -- webformat_shiki --include-ignored
# Cargo の機能が要らないこと、遮蔽、REPL
cargo test -p shiki-interpreter --test suite -- pure_shiki_and_zero_dep
# 評価器の中央値と確保回数
cargo run --release -p shiki-interpreter --example stdlib_bench -- benchmarks/stdlib-migration/query.shiki 101
# 置き換え前の値: 組み込みの版を別の作業ツリーに取り出し、例を写して実行する
git worktree add ../before cce2061e
cp crates/shiki-interpreter/examples/stdlib_bench.rs ../before/crates/shiki-interpreter/examples/
(cd ../before && cargo run --release -p shiki-interpreter --example stdlib_bench -- "$OLDPWD/benchmarks/stdlib-migration/query.shiki" 101)
# ネイティブと JavaScript（プロセス全体）
shiki build benchmarks/stdlib-migration/form.shiki --target native -o form
shiki build benchmarks/stdlib-migration/form.shiki --target js -o form.mjs
hyperfine -N -w 3 -r 31 ./form "node form.mjs"
```

`benchmarks/stdlib-migration/` の `url`、`query`、`form`、`cookie`、`ulid`、
`uuid`、`nanoid` を順に指定する。
