# ADR 0298 — JS と WasmGC の出力を Shiki へ移植する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#499](https://github.com/ks250206/shiki-lang/issues/499)、Epic #455 Phase 5.3

## 目的と境界

ADR 0296 の `lower` が作る検証済み Core IR から、Rust 版と同じ ESM と Source Map v3、WasmGC バイナリを Shiki で生成する。比較対象は `shiki build --target js --pipeline core` と、`SHIKI_WASMGC_JS_STRING=off` を付けた `shiki build --target wasm-gc` である。後者は UTF-8 ブリッジを使う移植可能な形式で、`wasm:js-string` を使う形式は扱わない。ランタイム（`runtime.mjs` などの連結と `host.mjs`）は Rust 版をそのまま共有し、Shiki 側では生成しない。

新しいモジュールは 4 つである。

- `compiler/sourcemap.shiki` は Source Map v3 を作る。行は LF・CRLF・単独の CR で区切り、列は UTF-16 単位で数える。BOM、日本語、サロゲートペアになる文字も同じ規則で扱う。
- `compiler/core_js.shiki` は `core_js.rs` と `bindings.rs` のエクスポート部を移植する。
- `compiler/async_sm.shiki` は `ir/asynchronous.rs` を移植する。
- `compiler/wasmgc.shiki` は `wasmgc/{types,emit,emit/sequence,emit/show}.rs` を移植する。

## JS と Source Map

`core_js.generate` はパッケージを検査し、`lower.core` で全関数を変換する。`check_portable_subset` は Rust と同じく F64・Char、ハンドラ、intrinsic を拒否する。`async fn` は Core 型の構築より前に、ファイル順と位置順で最初の宣言を SHK-B001 で拒否する。生成順は Rust と同じで、`core_trace.mjs` の定数、宣言を除く各関数、入口ファイルの `pub fn` と `main` のエクスポート、`$sources`、`asProgram` による起動、`sourceMappingURL` コメントの順である。各行は Core の位置を持ち、`site` は `'file:start:end'` で表す。

マップの JSON は serde_json と同じくキーを辞書順に並べる。`sources` は `shiki/{id}/{ファイル名}` の形式で、`sourcesContent` に元の文字列を入れる。ランタイムの行には対応を持たせず、その行数だけ先頭に `;` を置く。`$sources` の文字列は U+2028 と U+2029 もエスケープする。URL のファイル名は `form_urlencoded` と同じ規則で符号化し、空白は `%20` とする。

## 非同期の状態機械

`async_sm.async_main` は `main` または `@::main` が `async fn` かを調べる。`async_sm.machine` は `infer.Checked` から直接状態機械の Shiki ソースを組み立てる。`Channel` と `Task` は Core 型を持たないため、`hir.package` を通さない。生成するテキストは Rust の `render` と文字単位で一致する。型引数 `Channel.new[Int](2)` と `let` の型注釈は子ノードから除き、Rust の AST と同じ引数列にする。

`async_sm.specialize` はこのソースを `lower.package` で変換し、Rust と同じく次の書き換えを行う。

- 関数名・ブロック・引数・命令・終端の位置を、入口関数の名前の位置に置き換える。
- `shikiexit{k}` の事前条件トラップを、終了コードに対応する SHK-R011 とメッセージに置き換える。

## WasmGC

`wasmgc.generate` は非同期の入口なら状態機械を使い、それ以外は `lower.reachable(pkg, "main")` を使う。後者は Rust の `ir::lower_reachable` に対応し、`main` から到達する関数だけを単相化する。バイト列は `wasm_encoder` と同じ順で出力する。

- 型セクション: 再帰グループ（0x4E）を 1 項目とし、続けて追加の型を置く。
- 続くセクション: `shiki:host` の frame・trap・print の import、関数、tag、global、export、宣言のみの要素、datacount、コード、データ、`shiki.sites` カスタムセクションの順に並べる。`shiki.sites` には `[name,file,start,end,code,msg]` の JSON を入れる。

関数本体は Rust と同じ規則で生成する。

- 局所変数は生存区間で彩色し、`swap_remove` の一時変数プールを共有する。
- ブロックの切り替えは `br_table` のループで行い、後始末は `try_table` で巻き戻す。
- 整数の加減算と除算は検査付きの命令列にする。配列・スライス・StrView は境界を検査する。呼び出しと値の深さには 10000 と 100000 の上限を置く。
- 表示用の関数（ADT、タプル、配列、Option、Result、F64、文字列）は型ごとに 1 つ作り、要求順に番号を振る。

intrinsic は、ホストの import も補助関数も要らないものだけを移植した。

- F64 の四則演算・neg・abs・sqrt・floor・ceil・trunc・is_nan・is_finite
- `int.to_f64`、`f64.to_int`
- Int のビット演算とシフト
- `char.code` と `char.from`

それ以外の intrinsic は SHK-B001 `wasm-gc does not support intrinsic NAME (core_unsupported)` で拒否する。

## ドライバ

`compiler/main.shiki` に 2 つの段を加える。既存の段は変更しない。

```sh
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-js main.shiki out.mjs LINES math=math.shiki < main.shiki
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-wasmgc math=math.shiki < main.shiki
```

`emit-js` は、LINES 行のランタイムに続く JS、NUL だけの行、マップの順に出力する。`emit-wasmgc` は WasmGC モジュールを 16 進数で出力する。`NAME=PATH` はインポートするモジュールをファイル番号の順に追加する。読み込みには `files.root` または `read_root` を持つポリシーが必要である。失敗時は `! code file:start:end message` の 1 行を出す。

## Core 変換の修正

バイト単位で一致させるため、ADR 0296 の `lower.shiki` を次のように直した。いずれも Rust の `ir/lower` と `ir/cleanup.rs` に合わせる変更である。

- `lower.reachable` を追加した。到達する関数項目と `@try_from` には、まだ登録がなければその場でジョブを追加する。動的ディスパッチでは、トレイトの全スロットの宣言を実装メソッドより先にまとめて登録する（`Mono::table`）。
- ループが受け渡す可変束縛を、条件と本体で代入されるものに限定する（`enter_loop` の `assigned`）。while の後では、ループ外の束縛の値を入口の値に戻す。
- while の後方辺の前で後始末ハンドラを付け直す（`protect`）。
- 別の束縛の値をそのまま代入するときは、新しいブロック引数で値を分ける（`define`）。
- `xs[i] = v` の添字がリテラルでも変数でもなければ、一度だけ評価して再利用する（`$index`）。

修正後も `selfhost_lower` の 58 件のダンプ完全一致と `selfhost_check` は通過する。

## 検証と再現

```sh
cargo build -p shiki-cli --bin shiki
cargo test --locked -p shiki-cli --test selfhost_web -- --nocapture
cargo test --locked -p shiki-cli --test selfhost_lower --test selfhost_check
target/debug/shiki test compiler
```

`selfhost_web` の `differential` は、各ケースを Rust のバックエンドと自己ホスト版に通す。テスト用のドライバは `compiler/` のモジュールを一時ディレクトリに写して 1 回だけ実行する。比較の手順は次のとおりである。

- JS: Rust の `.mjs` がランタイムを除いた Shiki の出力で終わることを確かめる。Shiki のマップにランタイムの行数分の `;` を足すと、Rust の `.map` と一致することも確かめる。さらにマップの VLQ を復号し、すべての対応が元ファイルの行と UTF-16 列の範囲内にあることを確かめる。両方の `.mjs` を Node で実行し、終了コード・標準出力・標準エラー（`ファイル:行:列: error[コード]` とバックトレース）を比較する。
- WasmGC: Rust のバイナリとバイト単位で比較し、`WebAssembly.validate` で検証する。CLI と同じく 256 MiB スタックの Worker で `host.mjs` を使って実行し、標準出力とトラップ報告（関数・ファイル・開始・終了・コード・メッセージ）を比較する。旧経路の `shiki run --target wasm-gc` とも、標準出力と診断のファイル・行・コードを照合する。
- Rust が拒否するケース: 自己ホスト版の 1 行診断のコードと `パス:行:列`（文字単位）、拒否理由が Rust の診断に含まれることを確かめる。

`driver_stages` は 2 モジュールのパッケージを `emit-js` と `emit-wasmgc` に通し、Rust の出力と一致することを確かめる。

### 実測結果

`differential` の 14 件の結果は次のとおりである。

- JS: 8 件で JS とマップがバイト単位で一致し、Node での実行結果も一致した。値の表示、BOM と CRLF と絵文字を含む入口、CRLF の別モジュール、SHK-R001・R002・R004（requires と invariant）・R005・R007 を含む。残る 6 件は、Rust の Core JS と同じ位置・同じ理由で拒否した。内訳は F64 が 1 件、assert が 1 件、async が 4 件である。
- WasmGC: 13 件でバイナリが一致し、すべて `WebAssembly.validate` を通った。実行結果、トラップ報告、旧経路の出力も一致した。async と Channel の 4 件（join・sleep・defer、select、timeout、send と recv の受け渡し、close）を含む。
- `driver_stages`: 2 モジュールの JS・マップ・WasmGC が一致した。

## 制限

- SHK-R003（assert）は JS では Rust と同じく拒否する。WasmGC の Rust 版は、プレリュードの `assertion_message` とホスト依存の `trap.text` で assert を変換する。自己ホスト版はこれらを持たないため、assert を `wasm-gc does not support assert` で拒否する。テストはこの差を既知の差として固定する。
- ホストに依存する intrinsic は未移植である。対象は文字列化、文字列の大小変換、F64 の表示・解析・超越関数、JSON、正規表現、暗号である。
- `wasm:js-string` を使う形式、bindings 用の d.ts、legacy パイプラインの JS は対象外である。
- 自己ホスト版の検査器は型引数のない `Channel` 型を解決できない。テストの非同期プログラムでは `Channel[String]` と書く。
- `>>` などのビット演算は、Rust の厳密な変換が拒否する一方で自己ホスト版の `lower` は受け付ける（ADR 0296 の追加ケースと同じ）。そのため比較対象から外す。
- 自己コンパイルと全標準ライブラリの変換は #498 で扱う。
