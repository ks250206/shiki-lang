# 0291 純粋なアルゴリズムと高階メソッドの Shiki への移行

決定（#455 Phase 4、#489）。Rust と JavaScript に二重に実装されていた純粋な
組み込み `WebFormat`（`encode`、`decode`、`query`、`form`、`cookie`）を
`crates/shiki-syntax/std/webformat.shiki` の 1 つの Shiki 実装に置き換える。
インタプリタ、従来のネイティブ・WASI、JavaScript は同じ Shiki のコードを
実行する。`crates/shiki-interpreter/src/standard/webform.rs` と
`crates/shiki-cli/src/backend/javascript/webform.mjs` は削除した。

高階メソッド（`Iterator.map`、`fold`、`Array.sorted_by_key` など）と、その
他の組み込みは移さない。理由は「Rust に残す組み込み」に分類して記録する。

## 仕組み

* 暗黙の import。`parser::IMPLICIT_MODULES` は名前空間、モジュール、公開関数
  を対応付ける。リンクされるファイルが `WebFormat.f` と書けば、
  `import std.webformat as WebFormat` を最初の使用位置で補う。同名の型、
  関数、定数を宣言したファイルと、そのモジュール自身には補わない。明示の
  `import std.webformat as wf` と共存する。
* REPL。`parse_submission` は名前空間を別名として扱い、`link_implicit` が
  組み立て済みのセッションをリンクする。モジュールのファイル ID は入力の
  後に続ける。REPL はこれまで通り明示の import を受け付けない。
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
* バイト数の上限。UTF-8 の変換 `Bytes.utf8`、`Bytes.from_utf8`、
  `Bytes.from_latin1` だけをプリミティブとして使う。上限はターゲットごとに
  異なる（WASI 1 MiB、その他 16 MiB）。1 MiB を超える入力に限り
  `Bytes.from_utf8` に 1 MiB + 1 バイトを渡して判定し、以前の `BYTE_LIMIT`
  と同じ境界で同じ文言を返す。
* Core IR。std.webformat は `Bytes` の組み込みを呼ぶため、Core IR には
  変換できない。WebFormat を使うプログラムの経路は変わらない。
  `--pipeline auto` では従来の経路を使い、`core` では `SHK-B001` になる。

## 比較

測定環境は Apple M4 Max、macOS 27.2。ほかのビルドと同時に測ったため、
負荷平均は 80〜100 だった。遅延は比で読む。確保回数は決定的である。

| 群（負荷） | 出力の一致 | 評価器の中央値 前→後 | 評価器の確保回数 前→後 | ネイティブ 前→後 | JS 前→後 |
| --- | --- | --- | --- | --- | --- |
| url（`std.url` の encode/decode 各 100 回） | 一致 | 160 µs → 792 µs | 1,393 → 5,960 | 2.89 → 2.90 ms | 44.5 → 57.2 ms |
| query（16 組のクエリ 50 回） | 一致 | 173 µs → 3,960 µs | 3,583 → 35,032 | 2.77 → 3.48 ms | 45.3 → 66.5 ms |
| form（1 KiB の URL 形式と 3 部の multipart 各 10 回） | 一致 | 197 µs → 4,130 µs | 3,528 → 29,185 | 3.13 → 3.97 ms | 52.4 → 80.7 ms |
| cookie（200 回） | 一致 | 158 µs → 858 µs | 1,428 → 3,182 | 3.09 → 2.98 ms | 68.5 → 111.5 ms |

* 出力の一致。`crates/shiki-cli/tests/fixtures/webformat/corpus.shiki` は
  境界値を試す。空文字列、`%` の後の桁の欠落、不正な UTF-8、256 項目、8192
  バイトの見出し、重複した見出し、Kelvin 記号などである。4 ターゲットの
  出力 121 行は、置き換え前の Rust の出力 `corpus.stdout` とバイト単位で
  一致する。`CALL_DEPTH_LIMIT` の前後、REPL、診断も同じテストで確かめる。
  1 MiB と 16 MiB の境界は 4 ターゲットで手動で比べ、一致した。
* 以前の JavaScript だけが異なっていた。`WebFormat.decode("%EF%BB%BFa")`
  の結果から BOM を落としていた。現在は他のターゲットと同じく保持する。
* 評価器の時間と確保回数は 5〜23 倍に増える。組み込み 1 回が数十の評価
  ステップと配列の生成になるためである。URL の 1 成分は数 µs で処理できる。
  HTTP の `form` の上限 65536 バイトまでの本文なら数 ms で済む。
* ネイティブは Shiki のコードを Rust に変換するため、組み込みとの差は
  プロセスの起動時間（約 3 ms）の揺らぎに収まる。JavaScript はプロセス
  全体で 13〜43 ms 増える。

| 行数 | 削除 | 追加 |
| --- | --- | --- |
| Rust のランタイム（`standard/webform.rs`、`standard.rs` の署名と振り分け） | 315 | 0 |
| JavaScript のランタイム（`webform.mjs`） | 289 | 0 |
| Rust のコード生成（`backend.rs`、`direct.rs`、`lower.rs` の登録と深さ） | 24 | 37 |
| Rust の言語基盤（暗黙の import、REPL、診断、深さの判定） | 10 | 233 |
| Shiki（`std/webformat.shiki`、空行とコメントを除くと 418） | 0 | 459 |

アルゴリズムを持つ実装は 604 行から 459 行になった。言語基盤の 233 行は
一度だけ必要で、次に移す名前空間は `IMPLICIT_MODULES` と `FRAMELESS` に
1 行ずつ足す。

## Rust に残す組み込み

| 区分 | 組み込み | Rust に残す理由 |
| --- | --- | --- |
| 受け取り側のメソッド（高階を含む） | `Array`、`String`、`Iterator`、`Option`、`Result`、`Map`、`Set` などのメソッド（`prelude.rs` の `METHODS` にある 326 個の名前、`operations.rs`） | 下記の「高階メソッド」を参照 |
| ホストと効果 | `Console`、`Fs`、`Io`、`Http*`、`WebSocket`、`Dns`、`Tcp`、`Udp`、`Smtp`、`Process`、`Env`、`Clock`、`Sql`/`Db`、`Ai`、`WebRtc`、`Serial`、`Signal`、`Sys`、`Rpc`、`Wit`、`C` | OS とネットワークへのアクセスで、ポリシーと効果の検査を Rust が行う |
| 並行性と状態 | `Task`、`Channel`、`Mutex`、`Semaphore`、`Atomic`、`Cell`、`Gc`、`EventStore` | スケジューラと共有メモリの操作 |
| 暗号と乱数 | `Crypto`、`Hash`、`Digest`、`Ident`、`Uuid`、`Random` | 定数時間の実装と監査済みのクレート、エントロピー源。PRNG の分布はターゲット間でビット単位の一致を保証する |
| バイトと形式 | `Bytes`、`Compress`、`Json`、`Yaml`、`Toml`、`Csv`、`Safetensors`、`SciFormat`、`Raster`、`Plot` | 生のバイト列の大量処理と外部クレートの形式。型付きの codec は検査器が型から展開する。`Bytes` の UTF-8 変換は std.webformat の土台である |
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
   と直接経路がそれを使う。WebFormat の測定では、評価器で 5〜23 倍
   遅くなった。

## 再現手順

```sh
# 4 ターゲットの一致（ネイティブと WASI は rustc と wasm32-wasip1 が必要）
cargo test -p shiki-cli --test suite -- webformat_shiki --include-ignored
# 評価器の中央値と確保回数
cargo run --release -p shiki-interpreter --example stdlib_bench -- benchmarks/stdlib-migration/query.shiki 101
# 置き換え前の値: 親コミットを別の作業ツリーに取り出し、例を写して実行する
git worktree add ../before HEAD~1
cp crates/shiki-interpreter/examples/stdlib_bench.rs ../before/crates/shiki-interpreter/examples/
(cd ../before && cargo run --release -p shiki-interpreter --example stdlib_bench -- "$OLDPWD/benchmarks/stdlib-migration/query.shiki" 101)
# ネイティブと JavaScript（プロセス全体）
shiki build benchmarks/stdlib-migration/form.shiki --target native -o form
shiki build benchmarks/stdlib-migration/form.shiki --target js -o form.mjs
hyperfine -N -w 3 -r 31 ./form "node form.mjs"
```

`benchmarks/stdlib-migration/` の `url`、`query`、`form`、`cookie` を順に
指定する。
