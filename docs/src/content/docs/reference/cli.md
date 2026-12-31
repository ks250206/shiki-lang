---
title: コマンドと診断
description: CLI の引数、終了コード、JSON 診断とよくあるエラーの対処方法。
---

配布 ZIP と依存パッケージを手元に用意すれば、インターネット接続も Rust ツールチェーン（`rustc`、`cargo`、`rustup`）も不要です。Native・JIT（実行のみ）・WASI・WasmGC・JS をオフラインでビルド・実行できます。Native と WASI では拡張標準ライブラリと型付き Serde も利用できます。 Native のリンクには C ツールチェーンと OS の SDK、`shiki run --target wasm` には Wasmtime 51、JS と WasmGC の実行には Node.js 24 以上を用意してください。

## コマンド早見表

| コマンド | 動作 |
| --- | --- |
| `shiki check file.shiki` | 読み込んだファイルの宣言をすべて静的に検査 |
| `shiki check file.shiki --policy policy.json` | `Db.*` の呼び出しを実行ポリシーのデータベースと文に照合（[ADR 0210](https://github.com/ks250206/shiki-lang/blob/main/specification/0210-database-policy-check.md)） |
| `shiki check file.shiki --all` | [独立した複数のエラーをまとめて報告](../../guide/tools/#複数の誤りをまとめて調べる) |
| `shiki build app.shiki --target wasip2` | WASI 0.2 のコマンドまたは HTTP ハンドラーを生成 |
| `shiki run app.shiki --target wasip2 --timeout-ms 5000` | Wasmtime 51 以降でコマンドを実行し、5 秒でタイムアウト |
| `shiki build model.shiki --target gpu` | 同梱の GPU プロバイダをリンクして単体実行ファイルを生成 |
| `shiki build model.shiki --target js --webgpu` | WebGPU 用 JS を生成。WasmGC には `--target wasm-gc --webgpu` を指定 |
| `shiki build file.shiki --target wasm-gc -o app.wasm` | ADT、配列、文字列、ビュー、クロージャ、`dyn` 呼び出しを含む Core から WebAssembly を直接生成・検証 |
| `shiki wasm-gc-bundle app.wasm -o bundle` | 生成したコマンドを新規ディレクトリにまとめ、`main.wasm`、移植可能な `host.mjs`、`fetch.mjs`、`manifest.json` を出力。配布前に必要な権限と JSPI 対応を確認する。[ブラウザ・Worker 用テンプレート](https://github.com/ks250206/shiki-lang/tree/main/templates/wasm-gc)を参照。 |
| `shiki run file.shiki --target wasm-gc` | Node.js 24+ で実行。`auto` と `core` に対応し、未対応のプログラムと `legacy` は `SHK-B001` |
| `shiki run file.shiki [--no-dbg]` | 検査後に引数なしの `main` を実行。`--no-dbg`（または `SHIKI_NO_DBG=1`）は `dbg!(...)` 出力を抑止（`run`・`test`・`build`・`bench` 共通） |
| `shiki run -p NAME` / `--package NAME` | [ワークスペース](../../next/packages/#ワークスペース一括実行workspace)のメンバーを 1 つ選んで実行 |
| `shiki run file.shiki --stdin -- ARG...` | [標準入力とプログラム用の引数を渡す](../../guide/files/) |
| `shiki run app.shiki --policy host.json` | [外部操作に必要な権限を指定](../../guide/async/) |
| `shiki plot FILE.shiki\|- -o FILE.svg\|pdf\|eps\|png\|tiff [--dpi N] [--force]` | [図をファイルに書き出す](../../guide/plot/)。ラスター出力は `--dpi` で解像度を指定し、`--force` で既存ファイルを上書き |
| `shiki kernel file.shiki [--emit-certificate \| --certificate JSON]` | [自然数・添字付きベクトルの等式と公理への依存を検査](../../guide/kernel/)。証明書の出力・再検査に対応 |
| `shiki model file.json` | [有限状態機械の禁止状態・行き止まり・時相条件を検査](../../guide/kernel/)。入力の形式は `shiki model --help` に表示。遷移は `["draft", "review"]` か `std.fsm` と同じ `{"from", "event", "to"}` で書く |
| `shiki inspect file.shiki [--format json]` | [型付き Hole とリビジョンを確認](../../guide/assist/)。`patch` の入力を作るときは JSON で出力 |
| `shiki patch file.shiki edit.json [--format json]` | 1つ以上のファイルの Hole を補い、全体を再検査して変更案を表示。`edit.json` の形式は `shiki patch --help` に表示 |
| `shiki notebook file.shiki [--modules modules.json]` | 指定したモジュールを読み、引数のない関数をセルとして依存順に計算。関数の外に文は書けない |
| `shiki notebook file.shiki --html` | [対話型の図](../../guide/plot/) を含む自己完結した HTML を標準出力に書く |
| `shiki notebook file.shiki --ipynb [-o out.ipynb]` | 実行結果を含む Jupyter nbformat 4.5 に一方向で書き出す |
| `shiki notebook --stdio` | 標準入出力の JSON-RPC モードで Notebook セッションを起動 |
| `shiki notebook serve file.shiki [--port N] [--app] [--policy FILE] [--approve NAME]` | `127.0.0.1` だけで待ち受けるトークン付きのローカル Notebook を起動する（[ADR 0101](https://github.com/ks250206/shiki-lang/blob/main/specification/0101-interactive-notebook.md)） |
| `shiki mcp [--stdio]` | 標準入出力でコンパイラの検査機能を提供 |
| `shiki science --seed 42 --format json` | [テンソル演算の誤差を測定](../../guide/science/) |
| `shiki check file.shiki --profile strict` | [読み込んだ全関数の検証と証明書の再検査](../../guide/strict/) |
| `shiki <check\|prove> file.shiki --profile verified\|strict [--proof-terms] [--emit-certificate \| --certificate FILE]` | [証明項の生成・証明書の書き出し（`--emit-certificate`）と独立再検査（`--certificate`）](../../guide/proof-terms/)。`shiki check` で使うには `--profile verified\|strict` が必須（`shiki prove` は単独で指定可） |
| `shiki prove file.shiki --proof-terms [--certificate FILE] --emit-lean` | [検証条件と証明項を Lean 4 形式で出力](../../guide/proof-terms/)（`--emit-certificate`・`--format json` とは併用不可） |
| `shiki prove file.shiki --proof-terms --trust kernel\|checked\|solver [--solver z3\|cvc5\|z3,cvc5] [--timeout-ms N]` | [証明項の信頼境界（`--trust`）と使用ソルバー（`--solver`）を指定して検証](../../guide/proof-terms/)。`shiki check` で使う場合は `--profile verified\|strict` が必須。既定の `--trust kernel` は `--solver`・`--timeout-ms` と併用不可（`--trust checked\|solver` を指定） |
| `shiki lint file.shiki` / `--fix` / `--deny-warnings` | [Stage 2 の意味解析による lint 検査（`SHK-W001`〜`SHK-W013`、Phase 17 構文対応）と安全な自動修正](../../guide/development/)。マクロ展開や変換済みスパンは破損防止のため `--fix` を安全に拒否。ディレクトリでは `tests/` を含むすべてのモジュールを検査。警告が残ると終了コード 1。整形の差（`SHK-W002`）だけなら 0、`--deny-warnings` を付けると 1 |
| `shiki doc file.shiki` | Stage 2 問い合わせ API により `pub` な関数・型・トレイト・エフェクト・定数・再公開と契約（`requires` / `ensures` / `invariant`）を Markdown または JSON に出力。パッケージでは `src/` のすべてのモジュール |
| `shiki show NAME [--impls] [--json\|--format json]` | 型・関数・メソッド・トレイトの宣言や実装元を表示 |
| `shiki bench file.shiki --iterations 30 [--check-budget]` | `@bench` 関数ごとに平均・中央値・p95・秒間実行回数を計測。Native `@bench` では `--check-budget` で `@budget` 上限を検証。Rust 版では `@bench` がなければ main の実行時間を計測 |
| `shiki bench --suite arrays --iterations 3` | [配列の数値計算 5 例を計測](../../guide/profile/) |
| `shiki debug file.shiki [--break LINE] [--steps N] [--interactive]` | 式ごとに停止してローカル変数を表示。`--steps N` を付けると N ステップで正常に止まり、`--break LINE` がファイルの行数を超えると `SHK-D002` |
| `shiki fuzz file.shiki --seed 42` | パーサーの復帰と位置情報を検査 |
| `shiki guide [list\|TOPIC] [--lang en\|ja]` | 内蔵の言語ガイドを日本語または英語で表示 |
| `shiki explain SHK-T001` | 診断への対処を確認 |
| `shiki update --registry store` | `lock` と同じ規則で依存関係を更新 |
| `shiki prove file.shiki` | [契約から検証条件を生成して Z3 で検査](../../guide/proof/) |
| `shiki build app.shiki --target js --minify -o app.mjs` | コメントと不要な空白を除いた ES Module を生成。`--bindings typescript` とも併用可 |
| `shiki build lib.shiki --target js --bindings typescript -o pkg` | [ES Modules と型宣言を含む npm パッケージを生成](../../guide/javascript/) |
| `shiki run file.shiki --target js` | 生成した JavaScript を Node.js で実行 |
| `shiki build lib.shiki --target component` | [WIT と Wasm コンポーネントを生成](../../guide/interop/) |
| `shiki build app.shiki --target component --wit FILE.wit\|directory [--world NAME]` | [用意した WIT に合わせてコンポーネントを生成](../../guide/wit/#用意した-wit-に合わせてコンポーネントを作る)。world が複数あるときは `--world` で選ぶ。`import` した関数は、引数と戻り値が数値、`bool`、`char` なら呼び出せる |
| `shiki wit-bindings FILE.wit\|directory [--world NAME] [-o FILE.shiki]` | [WIT から型付きの呼び出しを生成](../../guide/wit/)。ディレクトリも指定でき、world が複数あるときは `--world` で選ぶ。`-o` を省くと標準出力に表示し、既存のファイルは上書きしない |
| `shiki build lib.shiki --target browser` | ブラウザ向けライブラリを生成 |
| `shiki build lib.shiki --bindings python` / `--bindings rust` | 検査済み関数と CPU テンソルのライブラリを生成 |
| `shiki build file.shiki --target wasm -o app.wasm` | [Wasm を生成して検証](../../guide/build/) |
| `shiki build file.shiki --target native --explain` | [使用するバックエンド、更新がコピーになる箇所、省いた検査を表示](../../guide/build/) |
| `shiki run file.shiki --target native` | ホスト用にコンパイルして実行 |
| `shiki run file.shiki --target jit` / `shiki test file.shiki --target jit` | [Cranelift でプロセス内にコンパイルして実行](#cranelift-jit)。全体を実行前に判定し、範囲外なら何も実行せずに `SHK-B001` |
| `shiki test file.shiki` | 検査後に `@test` 付き関数を実行。テストが 1 つも無ければ `no tests found` と表示（終了コード 0） |
| `shiki test tests/foo.shiki` / `shiki test src/bar.shiki` / `shiki test tests/` | パッケージ内のパスを渡すと、[上位の `shiki.toml` を見つけて依存を解決し、そのパスの下のテストだけを実行](#パッケージの一部をテストする) |
| `shiki test --list` | Stage 2 のケース一覧を実行せずに表示 |
| `shiki test --filter TEXT` / `--failed` | [名前に `TEXT` を含むテスト、前回失敗したテストだけを実行](../../guide/contracts/#テストを選んで実行する) |
| `shiki test --no-capture` | 成功したテストの出力も表示（既定では失敗したテストの出力だけを表示） |
| `shiki test -u` / `--update-snapshots` | [一致しないスナップショットを書き換える](../../guide/contracts/#スナップショットテスト) |
| `shiki test --timeout-ms N` | [各テストと前後処理の実行時間の上限を変える（既定は 10000 ms）](../../guide/contracts/#非同期テストとタイムアウト) |
| `shiki test --policy FILE` | [データベースや通信など、ホストの操作を許可してインタプリタで実行](../../guide/contracts/#データベースや通信を使うテスト) |
| `shiki test --watch` | ファイルの変更を監視してテストを再実行 |
| `shiki check --watch` / `shiki run --watch` | 変更のたびに検査（成功すると `checked FILE`）またはインタプリタでの実行をやり直す。`--target` で別の実行先を選んだ `run` と `--stdin` には使えない |
| `shiki test --frontend stage0 --coverage-lcov FILE` / `--junit FILE` | [行カバレッジを LCOV、結果を JUnit XML に書き出す](../../guide/contracts/#カバレッジと-ci-向けの出力) |
| `shiki new demo` / `shiki new numbers --lib` | [アプリ・ライブラリを作成](../../next/packages/)。足りない親ディレクトリも作成。パッケージ名は英字で始め、英数字・`-`・`_` を使う |
| `shiki init [--name NAME]` | 現在のディレクトリを初期化。ディレクトリ名がパッケージ名に使えないときは `--name` で指定。`src/lib.shiki` だけがあればライブラリとして初期化 |
| `shiki add numbers --path ../numbers` | ローカル依存を登録（`shiki.lock` があれば更新） |
| `shiki add numbers --version '^0.1' --registry DIR` | レジストリで版を確かめて条件を登録 |
| `shiki add math --git github.com/owner/repo --tag v1.2.0` | Git リポジトリ依存を登録（`--rev`, `--branch`, `--version`, `--subdir` に対応） |
| `shiki remove numbers` | 依存の登録を削除（`shiki.lock` があれば更新） |
| `shiki publish numbers --registry store` | [ディレクトリにライブラリを公開](../../guide/distribution/) |
| `shiki mirror URL NAME VERSION ED25519_HEX --registry DIR` | [配布元の署名を検査して取り込む](../../guide/distribution/) |
| `shiki lock --registry ../store` | 依存を解決して `shiki.lock` を更新 |
| `shiki run --locked` / `--offline` | 依存を固定して実行。後者はレジストリへのアクセスも禁止。`shiki.lock` がなければ `shiki lock` を案内して失敗 |
| `shiki sbom --offline` | 依存とライセンスを CycloneDX JSON に出力 |
| `shiki profile file.shiki [--policy FILE] [--loops] [--format json]` | [関数別の実行時間とヒープ割り当てを計測し、`--loops` でループ別の内訳も表示](../../guide/profile/) |
| `shiki abi app.wasm --metadata app.json` | ABI 4 とハッシュを照合。同じメジャー系列の古い安定版（例: `0.12.0`）の ABI 4 記録を受け入れるには `--compatible` を追加（旧 ABI 3 記録は `SHK-B002`） |
| `shiki compat` | [Edition 2026 の文法と標準メソッド](../compatibility/)を JSON に出力 |
| `shiki compat --against edition.json` | 保存した基準との互換性を確認 |
| `shiki cache info [--format json]` | ビルド・旧世代・依存（グローバルとワークスペース）・失敗テスト記録の各キャッシュのパス・件数・サイズを表示 |
| `shiki cache clean [--build] [--legacy] [--deps] [--failed-tests] [--all] [--dry-run] [--format json]` | 既定では依存キャッシュを保持したまま、ビルド・旧世代・失敗テスト記録のキャッシュを安全に削除 |
| `shiki policy explain [PATH] [--json\|--format json]` | 対象ソースおよび依存パッケージの宣言エフェクト・ホスト呼び出しを非実行で静的解析し、必要な権限種別と呼び出し位置を一覧表示（静的に確定できない具体値は `unknown` と明示） |
| `shiki policy check [PATH] --policy FILE [--target interpreter\|native\|wasm\|wasm-gc\|wasip2] [--json\|--format json]` | ターゲット別の実行ポリシー検証器（Native / WASI / WasmGC / Interpreter）を再利用し、不足権限・拒否対象・ターゲット非互換・`unknown` 対象・未使用の過剰許可を実行前に診断 |
| `shiki policy bundle --policy FILE [-o FILE]` | ポリシーの `statements_from` が指すライブラリの SQL を加え、実行ファイルに渡せる 1 つのポリシーを書く（[ADR 0474](https://github.com/ks250206/shiki-lang/blob/main/specification/0474-library-sql-policy.md)） |
| `shiki check` / `run` / `test` | 現在のパッケージを検査・実行・テスト |
| `shiki <fmt\|check\|lint\|test\|doc\|build> [--workspace \| -p NAME]` | `[workspace]` のメンバーを依存順の決定的な順序で一括実行（各メンバーの `shiki.lock` を独立解決し、外部依存のバージョンずれを警告） |
| `shiki test DIR` / `shiki check DIR` | `shiki.toml` のないディレクトリでは（`test` ではパッケージの外にある場合だけ）、その下のすべての `.shiki` ファイルを相対パスのモジュール（`account/deposit.shiki` は `account.deposit`）として検査・テスト。`run` はファイルの指定が必要 |
| `shiki fmt file.shiki` | ファイルを整形して上書き |
| `shiki fmt --check src` | ファイルを変更せず、整形が必要なら終了コード 1 |
| `shiki fmt --stdout file.shiki` / `shiki fmt -` | ファイルまたは標準入力の整形結果を標準出力に表示 |
| `shiki repl` | [対話環境を起動](../../guide/tools/#対話環境で式を試す) |
| `shiki lsp` | エディタ用の言語サーバーを標準入出力で起動 |
| `shiki doctor` | 対応機能、Stage 2 埋め込み状態（Stage 0 時は警告）、C コンパイラ、Wasmtime（51 以降）、Node.js（24.2 以降）、Z3、cvc5 を確認します。 |
| `shiki -V\|--version [-v\|--verbose] [--format json\|--json]` | 処理系のバージョン（`-v` / `--verbose` / `--json` でコミット SHA・Stage 2 埋め込み有無・実効 `primaryPipeline` も表示） |
| `shiki --help` / `shiki help` / `shiki help --all` | カテゴリ別の概要（`--all` で全コマンドの書式一覧）を表示 |
| `shiki help COMMAND` / `shiki COMMAND --help` | そのコマンドの書式だけを表示（`-h` も同じ。`shiki run file.shiki -- --help` の `--` より後はプログラムの引数） |

`run` は戻り値を自動表示しません。値を表示するには `println` を呼びます。プログラムの出力は標準出力、診断は標準エラーに送られます。

## `shiki show` で宣言を調べる

```sh
shiki show std.linalg.solve
shiki show std.linalg.Matrix.transpose
shiki show Array.map
shiki show dep.api.Widget
shiki show MyType.method
shiki show MyType --impls
shiki show MyTrait --impls --json
```

配布版 CLI は Stage 2 でソースを型検査し、対象の `main` やテストは実行しません。パッケージ内では短い名前、`src/` 以下のモジュール名、直接依存するパッケージの別名を使えます。例えば `dep.Item` は依存先の `lib` モジュールが公開する項目です。手元の依存関係を読み取り専用で参照します。標準ライブラリの `std.module.Item` はどのディレクトリからでも指定できます。`Array.map` は `Iterator.map` を検索するための略記です。コードでは `xs.iter().map(f)` と書き、配列を得るには `.collect()` を付けます。

通常は宣言、位置、ドキュメントをテキストで表示します。`--impls` を付けると、解析したモジュール群にある型またはトレイトの実装宣言を一覧できます。非公開の項目にはアクセスできません。`pub(pkg)` は現在のパッケージ内で参照できます。複数の候補がある場合は診断に示された修飾名で再検索してください。

短い名前がパッケージ内の非公開の宣言にも一致すると、検索は失敗し、参照できる候補だけを表示します。標準ライブラリの非公開の補助関数は短い名前での検索から除きます。型別名の `--impls` は解決先の型を検索します。バイト型とその実装は、`std.bytes` を読み込んでいないパッケージからでも `std.bytes` に表示します。`Complex`、`Soa`、`Tensor`、`Channel`、`AsyncStream` などの組み込み型と、`Complex.real` のようなメンバーは `prelude` に表示します。1 語の名前で検索すると、ソース内の宣言を同名の組み込みより優先します。

`Cat.name` が型固有のメソッドとトレイトのメソッドの両方に一致する場合、`main.Cat.name` は型固有のメソッドを選びます。トレイトのメソッドは `shiki show '<main.Cat as Named>.name'` のように名前全体を引用符で囲んで指定します。`qualifiedName` と `error.candidates` では、`<main.Box[Int] as Tag>.tag` や `<main.X as From[Int]>.from` のように対象型とトレイトの両方の型引数を保持します。

### JSON スキーマ バージョン 1

`--json` は標準出力にオブジェクトを 1 個出力します。共通のフィールドは `schemaVersion: 1`、`query`（指定名）、`ok`（真偽値）です。

| 成功時（終了コード 0）のフィールド | 意味 |
| --- | --- |
| `symbol` | `name`、`qualifiedName`、`kind`、`visibility`（`public` または `package`）、`module`、`package`（依存先の場合は別名）、`signature`、`documentation`、`location` |
| `symbol.location` | `path`、UTF-8 バイト単位の半開区間 `start`・`end`、1 始まりの行 `line` と Unicode 文字単位の列 `column`。組み込み項目の位置は null です。 |
| `symbol` のシグネチャ情報 | `typeParameters`、`bounds`、`effects`、`requires`、`ensures` は文字列配列。`parameters` は `name` と `type` の組の配列で、無名の組み込み引数の名前は空文字列です。`returnType`、`receiver`（組み込みのレシーバーパターン）、`effectRow`（開いたエフェクト行の変数）は文字列または null です。 |
| `impls` | `--impls` 省略時は空配列。各要素は `target`、`trait`、`signature`、`typeParameters`、`bounds`、`package`、`module`、`location`、`origin` を持ちます。`origin` は手書きの `handwritten`、組み込み導出の `builtin-derive`、外部導出の `external-derive` のいずれかです。導出時の位置は適用箇所を指し、トレイトの修飾名からテンプレートの定義元が分かります。 |

失敗時は `ok` が false になり、`error` に `code`、`message`、修飾名をソートした配列 `candidates`（曖昧な場合以外は空）が入ります。`private`、`unresolved`、`ambiguous`、`invalidTarget` や解析の失敗は終了コード 1、引数の誤りは 2 です。

## オフラインの言語ガイド

`shiki guide` と `shiki guide list` は実行ファイルに内蔵したトピックの一覧を表示します。
`generics`、`traits`、`effects`、`contracts`、`testing`、`performance` から選べます。
例を `main.shiki` に保存し、その下にあるコマンドで実行できます。
プロジェクト、リポジトリの取得、ネットワーク接続は不要です。パイプにはプレーンテキストを出力します。

```sh
shiki guide list
shiki guide effects --lang ja
shiki guide --lang en testing
```

`--lang ja` または `--lang en` を指定すると、その言語を優先します。
省略時は `SHIKI_LANG`、`LC_ALL`、`LC_MESSAGES`、`LANG` の順で最初の空でない値を使います。
`ja_JP.UTF-8` や `ja-JP` などは日本語、未設定や未対応の言語は英語になります。
`--lang` の値が不正な場合や未知のトピックでは終了コード `2` を返し、綴りの近いトピックがあれば候補を示します。

API 文書には `shiki doc`、診断の説明には `shiki explain SHK-T001` を使います。
`shiki show Array.map` で個別のシンボルを調べられます。

トピックを更新するには、`docs/src/content/docs/` 以下の日本語版と `en/` 以下の英語版で
`shiki-guide` コメントを探し、コメント内の要約、直後の説明段落、最初の Shiki コードブロックを一緒に編集します。
Cargo がビルド時に該当箇所を組み込みます。
`cargo test --locked -p shiki-cli --test suite cli_guide -- --test-threads=1`
で両言語の表示内容を照合し、例を実行できます。

### `shiki doc --format json` の項目

トップレベルは `schemaVersion`（`2`）と、`functions`・`types`・`constants`・`reexports`・`theorems` の配列です。`theorems` 以外の各要素には、次の 3 つの項目が必ずあります。

| 項目 | 例 | 意味 |
| --- | --- | --- |
| `name` | `"el"`、`"Point.area"` | モジュールの中での名前。メソッドと列挙子は型の名前が付きます |
| `module` | `"lib"`、`"shapes.core"` | 宣言（`reexports` では再公開）しているモジュール |
| `qualifiedName` | `"lib.el"` | `module` と `name` を `.` でつないだ名前 |

3 つの値は、パッケージのモジュールの数や、ファイル・ディレクトリ・`--workspace` のどれを指定したかで変わりません。パッケージの外にあるファイルでは、`module` はファイル名から `.shiki` を除いたものです。`std.web` のような標準モジュールでは、その名前です。

v0.14.2 までの `schemaVersion` 1 には `module` と `qualifiedName` がなく、モジュールが 2 つ以上あると `name` が `lib.el` になりました。その形が必要なときは `qualifiedName` を読んでください。Markdown の見出しは変わりません。

## 関数の計測と Stage 1 の開発ツール

引数なしで Unit を返す関数に `@bench` を付けます。`--filter TEXT` は修飾名の部分一致です。入力と結果を `bench.black_box` に通して、定数畳み込みや未使用の計算の削除を抑えます。

```shiki
import std.bench

@bench fn lookup() {
  let x = bench.black_box(41)
  let _ = bench.black_box(x + 1)
}
```

```sh
shiki bench main.shiki --filter lookup --target interpreter,jit --format json > base.json
shiki bench main.shiki --target interpreter,jit --baseline base.json
shiki bench main.shiki --target native --warmup 5 --iterations 100
shiki bench benchmarks/gpu/mlp.shiki --target gpu
shiki bench benchmarks/gpu/chain.shiki --target cpu,gpu --format json
```

v0.8.0 の `cpu` は CPU 上の Core VM を指定します。GPU 対応の Stage 2 CLI では `gpu` と `cpu,gpu` をオフラインで測定できます。結果を `bench.black_box` に渡すだけでも、各反復の終了時に GPU の完了を待ちます。`SHIKI_OPT_DISABLE=tensor_fusion` で融合を無効化できます。比較には全対象が扱えるコードを使ってください。GPU アダプタがなければ `SHK-B002` を返します。

付属の `benchmarks/gpu/` は Stage 2 の `.filled()` や `.ones()` を使うため、CPU との比較には `--target cpu,gpu` を指定します。`interpreter,gpu` では両方が読める `Tensor[F32, 2]([1.0, -2.0])` のような配列からの構築を使ってください。`native,gpu` は両方が扱えるスカラー演算などに使えます。Native AOT は Tensor に対応していません。

`--target` は `interpreter`（既定）、`cpu`、`gpu`、`jit`、`native`、`wasm`、`wasip2`、`wasm-gc`、`js` から選び、カンマ区切りで比較できます。`--warmup N`（0〜10000、既定 3）の予備実行後、関数ごとに約 1 ms を目安に反復数を調整します。`--iterations N`（1〜10000）で 1 サンプルの回数を固定できます。10 サンプルの測定に調整、コンパイル、プロセス起動は含みません。

JSON は `schemaVersion` 1、`target`、`benchmarks` を返します。各行に `target`、`name`、`warmup`、`iterations`、`samples`、1 回あたりの `minNs`、`meanNs`、`medianNs`、`p95Ns`、`maxNs` と `opsPerSec` が入ります。`--baseline FILE.json` とターゲット・関数名が一致すると `baselineMedianNs`、`deltaPercent`、`regression` を追加します。変化率が正なら低速化ですが、終了コードは変わりません。

`cargo run --locked -p shiki-cli --example stage1 -- ./stage1` で開発版を作ります。`./stage1 test main.shiki --format json` は引数なしの通常のテストを native で実行し、診断を標準エラーに、集計を標準出力に出します。`./stage1 bench main.shiki` も `--filter` に対応します。Stage 1/2 は既定で native を同一プロセス内で反復します。単体の Stage では native、cpu、gpu、cpu と gpu の比較以外に Rust 版 `shiki` を隣に置くか、`SHIKI_BENCH_DRIVER` にそのパスを設定します。信頼できる入力に限定してください。

`./stage1 lsp` または `shiki run compiler/main.shiki -- lsp` は標準入出力で診断、定義ジャンプ、ホバーを提供します。編集中の内容を優先し、UTF-16 位置で差分編集を受け取ります。インタープリターからディスク上の依存ファイルを読むには読み取り権限が必要です。 [ADR 0300](https://github.com/ks250206/shiki-lang/blob/main/specification/0300-self-hosted-test-bench-and-lsp.md)

Stage 0 のインタープリターでは `Cli.read_frame` を `Console` 効果で公開し、入力が事前に与えられていない場合は標準入力の読み取りに `cli_input` 権限を要求します。ヘッダーは 8 KiB、本文は 16 MiB を上限とします。Native では Stage 1〜3 の `compiler-bootstrap` プロファイルに限定し、`user` プロファイルの `shiki-rt` には含めません。

### インクリメンタルビルド

Stage 2 の `check`、`build`、`run`、`test` と自己ホスト版 LSP は、モジュールごとに型情報と名前解決の結果を再利用します。通常の関数本体だけを直した場合、変更のないモジュールの型検査を省略できます。Native は全入力が一致したときだけ Core を再利用し、毎回検証、最適化、オブジェクト生成、リンクを行います。プログラムとテストは毎回実行します。

- `shiki check main.shiki --no-cache` または環境変数 `SHIKI_NO_CACHE=1` で、コンパイラと C ランタイムのキャッシュを無効にできます。パッケージのダウンロードキャッシュは別です。
- `SHIKI_CACHE_TRACE=1` で再利用した項目（`hit`）と再計算した項目（`miss`）を標準エラーに出します。全体が一致するとモジュール別の照会は省略します。
- `SHIKI_CACHE_DIR` に自分だけが書き込めるディレクトリの絶対パスを指定します。未指定時は `SHIKI_BUILD_CACHE`、次に利用者のキャッシュを使います。`stage2-v1` 以下にはソース本文も含まれるため、共有・公開しないでください。コンパイラ停止中にこのサブディレクトリを削除すると再生成できます。
- `stage2-v1` の容量は既定で 1 GiB までです。超えると、長く使っていない項目から自動で削除します。上限は `SHIKI_CACHE_MAX_SIZE` で変えられます（例: `512M`、`4G`。`0` か `unlimited` で上限なし）。上限より大きい結果は保存しません。`shiki lsp` はキャッシュを読むだけで、削除も更新もしません。
- `--save-temps` と `--policy` はインクリメンタルキャッシュを使いません。通常の利用者ビルドでは保存時も C ランタイムを再利用できます。保存先を利用できない場合もコンパイルを続けます。`--emit core` と `--emit core-json` は従来の出力形式です。

#### キャッシュレポートの読み方

```sh
shiki check . --cache-report
shiki test . --filter selected --cache-report=json
shiki check . --format json --cache-report=json
shiki run . --target native --cache-report=json
```

1 行目は集計を標準エラーに表示します。2 行目は標準エラーに `cacheReport` オブジェクト（schemaVersion 1）を含む JSON を 1 行追加します。テスト結果や `SHIKI_CACHE_TRACE=1` の行とは分けて読み取ってください。3 行目のように `--format json` を併用すると、どちらのフラグでも診断やテストの JSON を保つため、同じ JSON を作業ディレクトリの `.shiki/cache-report.json` に書き出します。書き込みに成功するとファイルを一括で置き換えます。失敗すると前回のレポートが残ることがあります。自動処理では実行ごとに書き込み可能な新しいディレクトリを使うか、実行前に古いファイルを削除してください。レポートの出力に失敗しても標準出力や終了コードは変わりません。

このフラグは Stage 2 で 1 回の検査、テスト、または実行を行う場合に使えます。Stage 0、`--watch`、`--all`、ワークスペースの一括処理（`--workspace`、`-p`、`--package` を含む）など、ホストだけで処理する場合は指定できません。

`import`（インポート）、`graph`（グラフ全体）、`module`（モジュール別の型検査）の順に確認します。`adapted` は引数や型変換の書き換え後のモジュール照会を合算し、検査の結果、書き換えが不要なら各件数が 0 になります。各段階で `hit`（ヒット）、`miss`（ミス）、`not_queried`（未照会）、`restore_failed`（復元失敗）を別々に数えます。`store_skipped`（保存見送り）は書き込み時の集計なので、同じ項目がミスにも数えられます。`reasons` に結果ごとの理由と件数が入ります。

- 再実行で `graph.hit = 1`、`module.reasons.not_queried.graph_hit = 60` なら、60 モジュール分の照会と関数本体の型検査を省略しています。このとき、書き換えが必要なモジュール数はグラフの記録から分からないため、書き換え処理全体の省略を `adapted.reasons.not_queried.graph_hit = 1` と数えます。`host_replay` はホスト向けの変換も記録から復元したことを表し、検査は省略します。グラフにヒットした `check` は、読み込み、キー生成、復元だけを行います。テストではグラフを照会せず（`test`）、モジュールの表を照会し、選択したテストを実行します。インタープリターと JIT による実行では実行ファイルのグラフを照会せず（`in_process`）、モジュールの表を使います。
- キーが見つからない理由は `unknown`（不明）です。関数本体の変更で 1 件、公開宣言の変更で多数のミスが出ることがありますが、現在のキーだけでは失効の原因を断定できません。従来のトレースは読み出し時点の結果なので、件数が異なる場合があります。
- 復元失敗には、通常ファイル以外（`not_file`）、読み出し失敗（`read_failed`）、ファイルの切り詰め（`truncated`）、検査値の不一致（`checksum`）、空のデータ（`empty`）、不正な UTF-8（`invalid_utf8`）、スキーマの不一致（`schema`）があります。
- 復号に失敗した表（`decode`）だけを再検査し、成功すれば置き換えます。他の有効な表は再利用します。
- `full_check` は全体検査に切り替えた回数です。`no_cache`、`policy`、`cache_unavailable`、モジュール数やパスの不一致（`module_count`、`module_path`）、プレリュード追加後の再検査（`prelude_retry`）などを記録します。キー生成失敗は `source_key`、`graph_key`、`interface_key`、`context_key`、`module_key` で区別し、後ろの 3 つは全体検査に切り替えます。`implicit_imports` は暗黙のインポートによる照会の省略、`not_reached` はその段階に到達しなかったことを表します。
- モジュール照会前にパッケージ全体の所有権検査が失敗すると、`not_queried.check_failed` に省略した照会の件数を記録します。`store_skipped.check_failed` は型検査の失敗によって保存できなかった未キャッシュのモジュールと、検査成功時に保存する予定だったグラフを数えます。ホストに引き継ぐ機能（`host_requirement`）を使うパッケージのグラフも保存しません。テストではグラフを保存しません。
- メソッド本体への依存（`reread`）や警告（`warnings`）が残るモジュールは保存しません。宣言への参照を符号化できない場合は `declaration_reference`、書き込み失敗は `write_failed` です。
- 公開宣言が変わると推移的な依存元も再検査します。エントリーファイルの宣言、トレイト実装、マクロや derive のヘルパーなど、大域的な検索に影響する変更は全体に波及する場合があります。関数本体での `MustConsume` の使用などで所有権検査の `strict` が変わった場合も、すべてのモジュールを再検査します。`@no_alloc` と `local` は復元した表と新しい表を結合して検査します。

`timings_us` は実時間（マイクロ秒）です。`load` はソースの読み込みと探索、`parse` はインポートの再解析、`route` は Stage 2 とホストのどちらで処理するかの判定、`resolve` はモジュールの読み込みと名前解決（その内部の構文解析を含む）、`typecheck` は型推論と変換、`restore` はキャッシュの読み出しと復号、`key` はホストでのキー生成（コンパイラの識別を含む）、`host` はホスト向けの変換、`store` はキャッシュへの保存です。リンクやテストの実行など、ほかの処理はすべて `other` に入ります。どの時間も 1 つの項目だけに数えるので、合計は `total` に一致します（端数の切り捨てを除く）。0 は省略または 1 マイクロ秒未満を表します。

リポジトリのルートで `python3 scripts/bench_incremental.py PATH_TO_STAGE2 --report-modules 60` を実行すると、ディレクトリ用に合成したルートと、既定引数を使って呼び出すモジュール 1 件を含む構成で比較できます。`--mixed-modules 64` を使うと、総称関数、既定引数、型変換、derive を含むパッケージでネイティブ実行も計測します。

### キャッシュ管理（`shiki cache`）

Shiki はオフラインビルド（`--offline` / `--locked`）の再現性を損なわずに容量を回収できるよう、キャッシュを 4 つに分類して管理します。

- **ビルドキャッシュ**: 現行のインクリメンタルキャッシュ（`stage2-v1`）と C99 ランタイムキャッシュ（`dev-rt-v1`、`runtime-locks`）。
- **旧世代キャッシュ**: 現行ツールチェーンが参照しなくなった廃止済みディレクトリ（`cargo-v1`、`runtime-v1`、`native-v1`、`incremental-v1`）と、現行世代より古い番号の世代（`stage2-v*` / `dev-rt-v*` / `test-v*`）。将来の世代や無関係なディレクトリは削除しません。
- **依存キャッシュ**: グローバルの Git ベアミラー・検証済みバンドル（`$SHIKI_CACHE_DIR/git` または `~/.shiki/cache/git`）と、パッケージ内のワークスペース依存キャッシュ（`.shiki/cache`）。
- **失敗テスト記録**: `shiki test --failed` が使用する記録ファイル（`$SHIKI_TEST_CACHE/test-v1`、未設定時は `$XDG_CACHE_HOME/shiki/test-v1`・`~/.cache/shiki/test-v1`・Windows は `%LOCALAPPDATA%\shiki\test-v1`）。

```sh
shiki cache info
shiki cache info --format json
shiki cache clean --dry-run
shiki cache clean                 # ビルド・旧世代・失敗テスト記録のみ削除（依存キャッシュは保持）
shiki cache clean --legacy        # 旧世代キャッシュのみ削除
shiki cache clean --build         # ビルドキャッシュと旧世代キャッシュを削除
shiki cache clean --failed-tests  # 失敗テスト記録のみ削除
shiki cache clean --deps          # グローバルおよびワークスペースの依存キャッシュを削除
shiki cache clean --all           # 4 種類すべてのキャッシュを削除
```

`shiki cache info` は未作成のディレクトリを作りません。`incremental limit` の行（JSON では `categories.build.incrementalLimitBytes`、上限なしは `null`）に、`SHIKI_CACHE_MAX_SIZE` による現在の上限を表示します。`info`・`clean` ともにシンボリックリンク先を辿らず、キャッシュ外のファイルを誤って削除しないよう検査します。

### ポリシー診断（`shiki policy explain` / `shiki policy check` / `shiki policy bundle`）

Capability ベースの `--policy` を実行前に安全に把握・検証するため、フェイルクローズの静的診断コマンドを提供します。接続先アドレス・ファイルパス・環境変数名・SQL 文などの具体値を静的解析から自動生成すると過剰許可につながるため、`policy init` は提供しません。

- **`shiki policy explain [PATH] [--json|--format json]`**: Stage 2 の非実行 `module-info` クエリと静的ホスト呼び出し検査により、対象ソース・パッケージおよび解決済み依存パッケージの宣言エフェクトと必要な権限種別・呼び出し位置を一覧表示します。変数・文字列補間など静的に具体値を判定できない対象は推測せず、明示的に `unknown` として報告します。
- **`shiki policy check [PATH] --policy FILE [--target interpreter|native|wasm|wasm-gc|wasip2] [--json|--format json]`**: `compiler_host.rs` が提供するターゲット別ポリシー検証器（`native` / `wasm`・`wasip2` / `wasm-gc` / `interpreter`）をそのまま再利用してポリシーファイルを検証したうえで、不足権限・未許可の具体値・ターゲット未対応操作（非ゼロ終了）・静的に確定できない `unknown` 対象（警告）・プログラムが使用しない過剰／未使用の許可（警告）を実行前に診断します。
- **`shiki policy bundle --policy FILE [-o FILE]`**: `statements_from` のライブラリの SQL を `shiki.lock` と照合して読み、`statements` にまとめたポリシーを標準出力か `-o` のファイルに書きます。`statements_from` を含むポリシーは `--target native` と単体の実行ファイルでは使えないので、このコマンドの出力を渡します。元のポリシーは上書きできません。使い方は[データベースのガイド](../../guide/database/)を参照してください。
- **JSON 出力先とハンドラ解析**: `--json` / `--format json` の診断レポート（`policy check` の検証失敗による終了コード 1 を含む）は標準出力に出力されます。CLI の引数エラー（終了コード 2）やソース読み込み・構文解析エラーの JSON は標準エラーに出力されます。ホストハンドラ解析は安全側（関数内解析）で行われ、ハンドラに渡す直接のタスク呼び出し（例: `Fs.handle_read(Fs.read_text(...), cb)` や `Db.handle(Db.begin(...), cb)`）のみを差し替え済みとみなし、先に評価される引数式や `Clock.handle(tick(), ...)` / `Db.handle(txn(), cb)` 内の別関数本体は保守的に要求権限として報告します。

```sh
shiki policy explain app.shiki
shiki policy explain . --json
shiki policy check app.shiki --policy policy.json --target native
shiki policy check app.shiki --policy policy.json --target wasm --json
shiki policy check . --policy policy.json --target interpreter --locked --offline
shiki policy bundle --policy policy.json -o policy.bundle.json
```

### Stage 2 Unified CLI (ADR 0309)

コマンド引数は `--` の後に指定します。たとえば `shiki run examples/cli-tool.shiki --target js -- --help` は Node.js を使います。Node.js、Native と WASI 両コマンドでは、Stage 2 が `std.cli.parse` の静的スキーマを生成します。ホスト要件や `SHIKI_OPT_DISABLE=tail-rec` などの Core 最適化の設定は[ターゲット対応表](../targets/)を参照してください。

Stage 2 にはファイル、パッケージディレクトリ、または `shiki.toml` を渡します。ローカル path 依存のロックを必須にするには `--locked` を指定します。既定は native です。JIT は実行専用で、JS はソースマップも出力します。JS と WasmGC には Node.js、直接出力した WASI には Wasmtime 51 以降、証明には Z3 が必要です。信頼できる入力だけを実行してください。

Stage 2 は rustc を使わず Preview 1 を直接生成します。`--target wasm` の
`run`・`build`・`bench` で `--policy FILE` が使えます。ビルド時は検証だけを行い、
実行時に改めて権限を指定します。ルートはポリシーからの相対パスで、環境変数は
列挙した名前だけを渡します。プログラム引数は `--` の後に指定します。

```json
{"files":{"root":"data","allow":["read","create"]},"environment":["LANG"],"clock":true,"random":true}
```


```sh
./stage2 check . --locked --format json
./stage2 build src/main.shiki --target js -o app.js
./stage2 run . --target jit
./stage2 run . --target wasm-gc
./stage2 run . --target wasm
./stage2 prove . --timeout-ms 5000 --filter inc
```

[ADR 0309](https://github.com/ks250206/shiki-lang/blob/main/specification/0309-stage2-unified-cli-packages-and-prove.md)

## Shiki で書いた字句解析器

リポジトリの `compiler/` には、Shiki で書いたコンパイラの最初の段階として字句解析器があります（[ADR 0259](https://github.com/ks250206/shiki-lang/blob/main/specification/0259-selfhost-shiki-lexer.md)）。`shiki_syntax` の字句解析器と同じトークン、UTF-8 のバイト位置、`SHK-L001`・`SHK-L002` の診断を返します。

```sh
shiki run compiler/main.shiki --stdin < examples/hello.shiki
```

トークンごとに `種類 開始 終了` を 1 行で表示します。位置はバイト単位です。リテラルには ` = 値 | 符号を反転した値` が続きます。診断は最後に `! コード 開始 終了 メッセージ` の形で表示します。`compiler/` は `shiki check`・`shiki fmt --check`・`shiki test compiler/lexer.shiki` で検査できます。Rust の字句解析器との一致は `cargo test -p shiki-cli --test selfhost_lexer` で確かめます。native・JavaScript・WASM でも確かめるには `-- --ignored` を付けます。

### 実験版の構文解析と整形

リポジトリのドライバーは次の3段階にも対応します（[ADR 0278](https://github.com/ks250206/shiki-lang/blob/main/specification/0278-self-hosted-shiki-parser-and-formatter.md)）。いずれも標準入力からソースを1ファイル読みます。

```sh
shiki run compiler/main.shiki --stdin -- parse < examples/hello.shiki
shiki run compiler/main.shiki --stdin -- recover < examples/hello.shiki
shiki run compiler/main.shiki --stdin -- fmt < examples/hello.shiki
```

`parse` は CST を子から親の順に出力し、`--` の後に `ast.describe_program` で正規化した宣言と本体を出力します。式は子が先に並びます。ソース位置は UTF-8 バイト単位の半開区間です。マクロ呼び出し、定数の初期化式、`comptime` ブロックは未評価のまま保持します。`recover` はエラーノードを残し、末尾に診断を付けます。`fmt` は整形結果または診断を出力します。通常の CLI は Rust 版を使います。`cargo test -p shiki-cli --test selfhost_parser` でリポジトリのソースを使って両実装を比較できます。

### 実験版のコンパイル時評価

`comptime` 段階は `parse` の結果にマクロ展開、`const` の評価、`comptime` ブロックの畳み込みを適用します（[ADR 0293](https://github.com/ks250206/shiki-lang/blob/main/specification/0293-self-hosted-shiki-comptime-evaluation.md)）。

```sh
shiki run compiler/main.shiki --stdin -- comptime < examples/comptime.shiki
```

CLI は 2 段階を実行します。まずマクロを展開し、定数を置換し、閉じたブロックを最大 16,384 ステップで畳み込みます。続いて延期したブロックを未選択の分岐も含めて検査し、同じファイルの純粋関数を評価します。外側の実行時変数の参照やエフェクトの実行はできません。出力は値に置換した式、定数の初期値、マクロ展開、配列定数の使用位置の順です。失敗時は最初の診断を `! コード 開始 終了 メッセージ` の形で表示します。

延期したブロックの上限は各 200,000 ステップ、呼び出し深さ 64、配列 4,096 要素、文字列 65,536 UTF-8 バイト、値全体 262,144 バイトです。上限超過はブロックの位置、演算や assert の失敗は原因の式の位置を示します。単一ファイル内の一部の式に対応し、ジェネリックトレイトの解決やホストコードの実行は行いません。`cargo test -p shiki-cli --test selfhost_comptime` で構文段階と検査後の結果をそれぞれ Rust と比較できます。

### 実験版の名前解決と型推論

`check` 段階は `comptime` の結果に名前解決と型推論を適用します（[ADR 0294](https://github.com/ks250206/shiki-lang/blob/main/specification/0294-self-hosted-name-resolution-and-type-inference.md)）。

```sh
shiki run compiler/main.shiki --stdin -- check < examples/hello.shiki
```

出力は 2 種類の行です。名前の使用箇所ごとに `def 使用位置 宣言位置` を、式と束縛ごとに `type 位置 型` を、それぞれ位置の順に出します。位置は `ファイル:開始:終了` の形式で、UTF-8 バイト単位です。型検査に失敗した場合は、最初の診断を `! コード 位置 メッセージ` の形で表示します。診断のコード、位置、「did you mean」の候補を含むメッセージは Rust 版と同じです。

対象はスコープとシャドーイング、import と可視性、宣言の重複、型の表記と型別名、ジェネリクスと明示的な型引数、クロージャ、パターン、レコード、固有メソッド、組み込みメソッドです。エフェクト行、ハンドラの適用範囲、非同期タスク、トレイトの実装と境界、契約、ghost 式、レコード不変条件も検査します（[ADR 0295](https://github.com/ks250206/shiki-lang/blob/main/specification/0295-self-hosted-effects-traits-and-contracts.md)）。単位の次元演算、Complex の成分型、Tensor の形状と dtype、構造体を含む自動微分の引数と損失関数を検査します（[ADR 0308](https://github.com/ks250206/shiki-lang/blob/main/specification/0308-self-hosted-units-tensor-and-autodiff-checking.md)）。ビットフィールドの幅と重なり、パケットのバイト順、ジェネリックな `Codec` 変換、`@serde` のフィールド指定、`Soa[T]` の行・列操作も検査します（[ADR 0307](https://github.com/ks250206/shiki-lang/blob/main/specification/0307-self-hosted-layouts-codecs-and-soa.md)）。複数ファイルのパッケージは `compiler/check.shiki` の `check.check_package` に渡します。`cargo test -p shiki-cli --test selfhost_check` で、`compiler/` の全モジュールとリポジトリの例について Rust 版と比較できます。import のない全 193 件が Rust 版と一致します（一致率 100%、`KNOWN_GAPS` は 0 件）。`Box[U8].of(200)` のような型修飾付き呼び出し、オプショナル連鎖、入れ子の `dyn Trait` への変換、ローカルビュー、コレクションの構築を検査できます。Core は関数の明示的な型引数と通常の `?` による伝播に対応します。ジェネリックな固有 impl とオプショナル連鎖の書き換えは Rust の Core 変換の対象外です（[ADR 0306](https://github.com/ks250206/shiki-lang/blob/main/specification/0306-self-hosted-associated-calls-optional-chaining-and-collections.md)）。

この検査はソルバを起動しません。`check.obligations(sources)` は検査に成功すると検証対象の節を返します。`solver.encode` は各節を UTF-8 の `vc1 file owner kind expression start end` 形式で表し、expression は同じモジュール内の式の添字です。検証条件の生成は Rust の `shiki prove` が担当します。既定の Z3 経路は `z3 -smt2 <file>` を起動し、SMT-LIB の時間制限と複数の照会で共有する実時間の上限を設けます。標準出力の読み取りは最大 1 MiB です。タイムアウト、エラー、`unknown` は証明になりません。プロセスのメモリ使用量は隔離しません。通信形式と信頼の前提は ADR 0295 を参照してください。

### 実験的な HIR・Core IR 変換

セルフホスト版の `lower` は入力を展開・型検査し、関数を単相化して Core IR を検証します。成功時は最適化前の `shiki-core v1` を出力します。

```sh
shiki run compiler/main.shiki --stdin -- lower < tests/conformance/option.shiki
cargo test --locked -p shiki-cli --test selfhost_lower
```

複数ファイルはパスとソースの組の配列を `lower.package` に渡します。入口のパスは `@` です。失敗時は `! code file:start:end message` の 1 行を返し、未対応の変換は `SHK-B001` で示します。#497 のテストではダンプの完全一致と両 verifier を確認し、実行可能なケースは CoreVm の出力とトラップも比較します。 [ADR 0296](https://github.com/ks250206/shiki-lang/blob/main/specification/0296-self-hosted-hir-and-core-lowering.md)

### 実験的な JS・WasmGC 出力

セルフホスト版の `emit-js` と `emit-wasmgc` は、`lower` が作る Core IR から JS と WasmGC を出力します。JS は ESM と Source Map v3 です。WasmGC は `SHIKI_WASMGC_JS_STRING=off` の UTF-8 ブリッジ形式のバイナリで、16 進数で表示します。比較対象は `shiki build --target js --pipeline core` と `--target wasm-gc` で、どちらもバイト単位で同じ出力を目指します。非同期の `main` は状態機械に変換してから WasmGC にします。

```sh
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-js main.shiki out.mjs 0 math=math.shiki < main.shiki
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-wasmgc math=math.shiki < main.shiki
cargo test --locked -p shiki-cli --test selfhost_web
```

`emit-js` の 4 番目の引数は、先頭に共有するランタイムの行数です。出力は JS、NUL だけの行、マップの順に並びます。マップの列は UTF-16 単位で数え、BOM、CRLF、日本語、サロゲートペアの文字に対応します。`NAME=PATH` はインポートするモジュールをファイル番号の順に追加します。読み込みには `read_root` を持つポリシーが必要です。失敗時は `! code file:start:end message` の 1 行を返します。

#499 では、推移的な import とダイヤモンド型の import で、JS、ソースマップ、WasmGC の各出力が Rust とバイト単位で一致することを確認します。#497 の Core ダンプ 68 件と CoreVm の対照実行 59 件に加え、配列更新、修飾付き列挙子、`Array[dyn Val]`、文字列の `match` を検証します。型引数を省略した `Channel` は `Channel[String]` になります。WasmGC の `assert` は失敗時に SHK-R003 を報告し、比較式では左右の値も表示します。Core JS は Rust と同じく `assert` を拒否します。[ADR 0298](https://github.com/ks250206/shiki-lang/blob/main/specification/0298-self-hosted-js-and-wasmgc-codegen.md)
### Core IR の dump と verifier

`compiler/` には Core IR の読み込み・dump・verifier もあります（[ADR 0264](https://github.com/ks250206/shiki-lang/blob/main/specification/0264-selfhost-core-ir-dump-and-verifier.md)）。`shiki_interpreter::ir::dump_core` が出力した `shiki-core v1` のテキストを標準入力から読み、同じテキストをもう一度出力します。続けて `--` の行を出し、最後に検査結果を表示します。

```sh
shiki run compiler/main.shiki --stdin -- core < program.core
```

入力のダンプは `shiki build <file> --target core-ir` で作れます。このコマンドはプログラムを実行せず、Core IR に変換・検証した結果の正規ダンプを標準出力（`-o FILE` を付けるとそのファイル）へ書き出します（[ADR 0263](https://github.com/ks250206/shiki-lang/blob/main/specification/0263-executing-verified-core-ir-on-phase0-vm.md)）。Core の範囲外のプログラム、`--pipeline legacy`、`--bindings` との組み合わせは `SHK-B001` で終了し、`-o` のファイルは書きません。出力はそのまま Shiki 版の読み込みに渡せます。

```sh
shiki build app.shiki --target core-ir | shiki run compiler/main.shiki --stdin -- core
```

検査に通れば `ok` を 1 行表示します。通らなければ違反ごとに `関数 宣言 ブロック 命令 値 Span 種類` を 1 行で表示します（例: `f1 - b3 i0 v5 @2:39..82 TypeMismatch(Int, Bool)`）。無い要素は `-` です。並び順と種類は `ir::verify` と同じです。入力が dump として読めないときは `! line N: 理由` を表示します。Rust 版との一致は `cargo test -p shiki-cli --test selfhost_ir` で確かめます。このテストは共有コーパス `compiler/ir_corpus.shiki` の全例で、dump がバイト単位で一致すること、拒否の理由が一致することを確かめます。コーパスは `SHIKI_BLESS=1` を付けて同じテストを実行すると再生成されます。`shiki test compiler` はコーパスの全例を Shiki だけで検査します。

### Shiki からの Core リンク

```sh
shiki run /path/to/compiler/main.shiki --stdin --policy policy.json -- link OUTPUT CC TARGET PREFIX < core.json
```

出力先で実行し、`files.root` にそのディレクトリ、`files.temp` に `.` を指定します。Shiki が `core.json` を作り、作業ディレクトリの Unicode スカラー列を `shiki_emit_v1(Array[Int]) -> Int` に渡します。信頼するライブラリ（`libshiki_compiler.dylib`、`libshiki_compiler.so`、`shiki_compiler.dll`）、ファイルの read/create/modify、リンカーの正確な引数と環境を許可します。CC は絶対パス、TARGET は `msvc` または `host` です。4 MiB を超える入力では `--stdin` を外し、PREFIX の後に JSON の相対パスを追加して `file_limit` を引き上げます（最大 64 MiB）。[ポリシー生成例](https://github.com/ks250206/shiki-lang/tree/main/crates/shiki-cli/examples/link_core) では OUTPUT の後に相対パスを指定します。

### 実験版の Stage 1 Native コンパイラ

Stage 0 の専用ビルダーで Shiki 版コンパイラを作ります。生成した実行ファイルは入口のディレクトリを基準に import を解決します。標準入力（`--stdin` または `-`）は単一ファイル用です。

```sh
cargo run --locked -p shiki-cli --example stage1 -- ./stage1
./stage1 check examples/modules/main.shiki
./stage1 build examples/modules/main.shiki -o ./points
./points
./stage1 run examples/modules/main.shiki
printf 'fn main() effects { Console } { println(42) }\n' | ./stage1 build --stdin -o ./answer
./stage1 build examples/modules/main.shiki --emit clif
./stage1 fmt --check examples/modules/main.shiki
```

モジュールの例は 25 を表示します。`--emit core|core-json|clif|obj|exe` で出力を選べます（既定は `exe`）。CLIF では Shiki の ABI 計画に続いてホストの Cranelift 命令列を表示します。実行ファイルとオブジェクトには `-o` が必要です。リンクには `--cc`、`--target-env host|msvc`、`--staging-prefix` を指定できます。作業場所は出力先と同じファイルシステムにしてください。呼び出し元の権限で実行するため、信頼できるソースとリンカーを使ってください。 [ADR 0297](https://github.com/ks250206/shiki-lang/blob/main/specification/0297-self-hosted-native-codegen-and-cli.md)

Stage 2 の `--emit clif` の先頭コメントは、Core 最適化と参照カウント操作の省略を行う前の所有権計画です。生成結果は続く Cranelift 命令列で確認できます。呼び出し、巻き戻し、中断を越えて保持する値と Rust・Shiki の計画の比較方法は [ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md) を参照してください。

### Stage 1 のビルドを比較する

`stage1 build ENTRY -o OUT --save-temps DIR` は、未使用の DIR にソース全文を含む Core JSON、Core テキスト、オブジェクト、C ランタイムと対象 OS を残します。出力と同じファイルシステムを使ってください。リポジトリ直下から次のように比較できます。a と b は新規ディレクトリです。

```sh
python3 scripts/selfhost_determinism.py capture ./stage1 examples/modules/main.shiki a --name out_a
python3 scripts/selfhost_determinism.py capture ./stage1 examples/modules/main.shiki b --name out_b
python3 scripts/selfhost_determinism.py compare a b
```

JSON にサイズと SHA-256、または最初に異なる段階と 0 起算のバイト位置を表示します。不一致の終了値は 1 です。

信頼できるコンパイラのソースをビルドするときだけ、`build` に `--profile compiler-bootstrap` と `--compiler-host LIB` の両方を指定します。このプロファイルでは呼び出し直後に `await` するホスト操作を同期実行します。既定の user プロファイルはコンパイラライブラリをリンクしません。生成したコンパイラの隣に同じ共有ライブラリを置いてください。`capture` はこのコピーも行います。

macOS では Stage 1 の生成後に次のように実行します。Linux ではライブラリ名を `libshiki_compiler.so` に変更してください。

```sh
python3 scripts/selfhost_determinism.py capture ./stage1 compiler/main.shiki bootstrap-a --name stage2 --compiler-host target/debug/libshiki_compiler.dylib
./bootstrap-a/stage2 build examples/modules/main.shiki -o ./example
./example
```

比較ではツールチェーンを先に確認し、Core、プログラムのオブジェクト、ランタイムのオブジェクト、実行ファイルの順に検査します。生成に使ったコンパイラが異なる場合、`compare A B --ignore-producer` でその識別情報だけを比較から除外できます。[ADR 0301](https://github.com/ks250206/shiki-lang/blob/main/specification/0301-self-hosted-build-determinism.md)

### 4 段階のセルフビルド

Rust stable、C ツールチェーン、Python 3、Node 24 以上を用意し、ワークスペース直下で実行します。Rust のビルダーが Stage 1 を作り、以降は各世代のコンパイラが同じソースを別々のディレクトリにビルドします。

```sh
python3 scripts/selfhost_bootstrap.py --release --report target/selfhost-bootstrap/report.json --failure-artifacts target/selfhost-bootstrap/failure-repro
```

CI の selfhost ジョブは Native のトラップ位置や WasmGC の実行を含む 16 件を各段階で検証します。`stages` に件数、各ケースのハッシュ、ビルド時間とサイズを、`parity.stage2EqualsStage3` にバイト一致の判定を記録します。不一致時は終了値 1 となり、`parity.firstDifference` で最初に異なる成果物と 0 始まりの位置を確認できます。再現資料にはソース本文が含まれます。測定値と検証範囲は [ADR 0302](https://github.com/ks250206/shiki-lang/blob/main/specification/0302-stage2-stage3-bootstrap-byte-parity.md) を参照してください。

Map と Set を永続 AVL 木に変更し、挿入・削除を O(log N) にしました。Apple M4 Max（macOS 27.2.1）で Stage 2 は 115.450 秒、Stage 3 は 311.043 秒でした。ADR 0302 の Stage 3（468.711 秒）と比べて約 1.51 倍の速度です。全 4 段階が各 16 件中 16 件に合格し、Core 2 ファイル、オブジェクト 2 ファイル、28,361,704 バイトの実行ファイルが一致しました。[ADR 0303](https://github.com/ks250206/shiki-lang/blob/main/specification/0303-persistent-balanced-tree-map-set.md) に測定条件とハッシュを掲載しています。

## パッケージの一部をテストする

```sh
shiki test                    # src/ と tests/ のすべてのテスト
shiki test tests/foo.shiki    # このファイルのテストだけ
shiki test src/bar.shiki
shiki test tests/             # tests/ の下のテストだけ
```

`shiki test` にファイルかディレクトリを渡すと、そこから上に向かって `shiki.toml` を探します。見つかれば、そのパッケージとして依存を解決し、指定したパスの下のテストだけを実行します。`tests/` のファイルは、自分のパッケージ（`import req.m`）も `shiki.toml` の依存も読み込めます。読み込んだモジュールのテストは、パスの外にあれば実行しません。`shiki.toml` そのものか、パッケージのディレクトリを渡すと、全体をテストします。`--target jit`・`--filter`・`--list`・`--watch` とも組み合わせられます。

`shiki.toml` がなければ、ファイルやディレクトリを単独で扱います。`shiki.toml` が壊れているか、依存を解決できない場合は、`import` のないファイルだけを単独で実行し、それ以外は `SHK-I004` などのエラーになります。

## Cranelift JIT

`shiki run --target jit` と `shiki test --target jit` は、型検査したプログラム全体を Core IR に変換・検証し、Cranelift で機械語にしてから実行します（[ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md)）。既定の `shiki run`・`shiki test` は変わりません。JIT と開発用オブジェクト出力は、Core IR に変換できる範囲で、検査付き整数演算、スカラーの比較とアサート、構造体、列挙型、ガード付き match、クロージャ、動的呼び出し、配列、文字列、ビュー、契約、`?`、`defer`、`errdefer`、Console 出力に対応します。属性なしの `@test` は `--timeout-ms` で制限できます。終了コード、テキストと `--format json` の診断（コード、メッセージ、UTF-8 バイト範囲、`SHIKI_BACKTRACE` のバックトレース）、`shiki test` の報告はインタプリタと一致します。`Soa[T]` や既定値を使う構造体リテラル（`Cfg { a: 10, .. }`）など、ホストの変換が対応しない構文を含むテストは、セルフホストコンパイラが Core IR に変換します。

```sh
shiki run app.shiki --target jit
shiki test app.shiki --target jit --format json
```

範囲外の構文（F64、テンソル、非同期処理、OS 効果、`@test(...)` など）が 1 つでもあれば、どのテストも実行せずに最初の位置を `SHK-B001` で示します。インタプリタへは戻りません。`--pipeline legacy`、`--coverage-lcov`、`--watch`、`--policy`、`--stdin`、`--` 以降の引数、`shiki build --target jit` は使えません。

Native は Cranelift と C99 ランタイムを使用します。拡張標準ライブラリには同梱のプロバイダーをリンクします。

`SHIKI_JIT_TIMINGS=FILE` を設定すると、実行ごとに読み込みと型検査（`frontendUs`）、Core IR への変換と検証（`lowerUs`）、Cranelift のコンパイル（`codegenUs`）、1 回目の実行（`executionUs`）、プロセス開始からの時間（`processUs`）を 1 行の JSON で追記します。`SHIKI_JIT_ITERATIONS=N` を加えると、`run` は同じコードで `main` をさらに N 回実行し、1 回あたりの中央値と p95 を記録します。`python3 -B scripts/bench_jit.py` は毎回新しいプロセスで計測し、中央値と p95 をまとめます。

## 診断の読み方

`sample.shiki:3:12: error[SHK-T001]: expected Int, found Bool` は、3行目の12文字目で整数が必要なところに真偽値が渡されたという意味です。別の関数や文に独立した型エラーがあれば、続く行にまとめて表示されます。先頭のエラーから順に修正してからもう一度検査してください。

| 診断コード | 確認すること |
| --- | --- |
| `SHK-L001` / `SHK-L002` | 閉じ忘れ、エスケープ、数値の範囲 |
| `SHK-F001` | 整形でトークンが変化するため処理を停止。元のコードを確認 |
| `SHK-W001`〜`SHK-W013` | `shiki lint` の警告: 未使用の引数（`SHK-W001`）、整形の差（`SHK-W002`）、未使用のローカル変数（`SHK-W003`）、再代入されない `let mut`（`SHK-W004`）、未使用の `import`（`SHK-W005`、`import a.{X, Y}` は選んだ名前ごと）、使われない非公開の関数（`SHK-W006`）、到達しないコード（`SHK-W007`）、無効な `// shiki-allow`（`SHK-W008`）、前の整数の範囲とリテラルがすべての値を覆うため到達しない `match` の腕（`SHK-W009`）、`Map` にすると同じキーの組を失う `group_by_key`（`SHK-W010`）、Stage 2 が検出する `Result` 戻り値の無言破棄（`SHK-W011` / `unused_result`）、`let _ =` または文として結果を捨てた `Task.sleep`（`SHK-W012` / `discarded_sleep`、[待ち時間の上限](../../guide/concurrency/#待ち時間の上限とデッドロック)）、後置の `.await` で括弧を省ける入れ子の前置 `await`（`SHK-W013` / `nested_await`） |
| `SHK-D001` / `SHK-D002` | `shiki debug` の既定のステップ上限（10,000）、ファイルの範囲外の `--break` |
| `SHK-X000` | セルフホスト（Stage 2）の型検査器が対応していない式・文・代入先、または検査中の想定外の構文ノード。示された位置を別の書き方に直す。正しい Shiki のコードなら、メッセージ全体とプログラムを添えて報告する |
| `SHK-P001` | 括弧、区切り、対応している構文 |
| `SHK-N001` / `SHK-N002` | 未定義の名前、同名の宣言 |
| `SHK-N003` | 列挙型のバリアント名は大文字で始める |
| `SHK-N004` | 名前、フィールド、メソッドの公開範囲 |
| `SHK-I001` | ファイルやディレクトリの読み書き: パスが存在するか、UTF-8 のテキストか、書き込めるか。`--failed` などが使うキャッシュの場所 |
| `SHK-I002` / `SHK-I003` | モジュール名とパスの対応、循環や深すぎる読み込み。見つからないモジュールは探したファイル（`looked for .../src/pkg/geo.shiki`）と、パッケージで `pkg` が依存にない場合はその旨を示す |
| `SHK-I004` | `shiki.toml` の記述、依存パスと循環 |
| `SHK-T001` | 引数や戻り値の型、末尾のセミコロン |
| `SHK-T002` | 引数の数、フィールドの不足。省いたフィールドに既定値があれば `missing field 'c'; it has a default, add '..' to use it` と表示するので、`P { a: 1, .. }` のように末尾へ `..` を足す。`..` がなければ既定値は使われない |
| `SHK-T003` | 型推論に必要な注釈。例えば `let x: Option[Int] = None` |
| `SHK-T004` | 再代入先の `mut`、クロージャーの中での捕捉した変数への代入 |
| `SHK-T005` | `?` の内側と外側の型、契約内の制御移動 |
| `SHK-T006` | `shiki explain` に登録されたコード（クロージャーは `let mut` 変数を値で捕捉するため新しい値を返して更新する）。なお、捕捉した `let mut` 変数への代入は現行の型検査器では `SHK-T004` を報告する |
| `SHK-T007` | トレイトの制約、メソッドの不足や型の違い |
| `SHK-C001` / `SHK-C002` / `SHK-C003` | [コンパイル時の計算](../../guide/comptime/)と `const` の初期化式の純粋性、式や展開の上限、算術エラー |
| `SHK-C004` | `const` どうしの循環参照 |
| `SHK-T008` | 辞書のキー、集合の要素の型 |
| `SHK-T009` / `SHK-T010` | テンソルの形状・精度と物理量の単位 |
| `SHK-T011` | [CSV または JSON](../../guide/data-exchange/) で扱えない型。具体的な型と各フィールドを確認 |
| `SHK-T013` | [アフィン型の値](../../guide/typestate/) の再使用、複製可能な場所への保存 |
| `SHK-T014` | [`@no_alloc` の関数](../../guide/no-alloc/) とその呼び出し先のヒープ割り当て。理由と呼び出しの列を確認 |
| `SHK-T012` | 不変条件のある構造体のフィールドへの代入、または定数だけで条件を満たさないリテラル。[型名.try_from](../../guide/checked-records/) かリテラルで新しい値を作成 |
| `SHK-T016` | [`local` の値](../../guide/local-views/) やそこから借りたビューが、戻り値・`local` でない変数や引数・より長く生きる変数へ出ている。`to_string()`・`to_array()` で複写するか、受け手を `local` にする |
| `SHK-T015` | 副作用のない式の値を文として捨てている。`xs.push(x)` は新しい値を返すだけなので `xs = xs.push(x)` と書く。捨てる場合は `let _ = ...` |
| `SHK-R008` | 配列の長さとテンソルの要素数 |
| `SHK-M001` / `SHK-M002` | `SHK-M001` は `match` の分岐の漏れ、または一致しない値がある `let` のパターン。分岐の漏れでは ``non-exhaustive match: missing `C`; add the case or an unguarded wildcard`` のように、足りない例を 1 つ示す（例を作れなければ省く）。Stage 0 と Stage 2 のどちらでも、`check`・`lint`・LSP・`run`・`build` が報告する。`SHK-M002` は到達不能な分岐と、常に一致する let-else |
| `SHK-M003` | パターンの網羅性解析の上限。`match` を分割・単純化 |
| `SHK-M004` | or パターンの選択肢ごとに束縛する名前の違い |
| `SHK-K001` / `SHK-K002` | 証明規則と証明書の対応 |
| `SHK-M005` | `shiki model` の状態名、遷移先、時相条件の宣言 |
| `SHK-H001` / `SHK-H002` | 未実装の式・パッチの対象やリビジョン |
| `SHK-N005` | セルの循環参照や未対応の宣言 |
| `SHK-E001` | `effects` 宣言と呼び出し元 |
| `SHK-E002` | 非同期関数と `await` の使い方 |
| `SHK-I005` | 実行ポリシーの形式・パス |
| `SHK-I006` | `shiki check --policy FILE` で、`Db.*` の呼び出しがポリシーと合わない。データベース名・文の名前・パラメーターの個数・結果の列と行の構造体のフィールド |
| `SHK-R006` | 標準出力・ファイル・ソケット・プロセスの入出力の失敗。メッセージ、パス、権限を確認 |
| `SHK-R007` | 配列の添字や take の個数、`m[k] += v` などで更新する `Map` のキー |
| `SHK-R009` / `SHK-R010` | タスクの中止・ワーカーの起動失敗 |
| `SHK-R011` | main（同期・非同期とも）が `Err(e)` または `None` を返した。メッセージは `e` を `println` と同じ形で表示したもの。入力や権限を確認 |
| `SHK-R012` | `panic(msg)`・`todo()`・`unreachable()` を呼び出した。メッセージは `msg`、`not yet implemented`、`entered unreachable code` |
| `SHK-R001` / `SHK-R002` | 整数の範囲、シフト数、ゼロ除算 |
| `SHK-R003` | `assert` の失敗、`unwrap` / `expect` / `clamp` などの明示的トラップ |
| `SHK-R004` | 契約（`requires`・`ensures`・`invariant`・`decreases`）の実行時失敗 |
| `SHK-R005` | 呼び出しや値の深さの上限 |

`SHK-R005` の上限は、インタプリタとネイティブでは呼び出しの深さ 10,000・値の入れ子の深さ 100,000、JavaScript でも呼び出しの深さ 10,000・値の入れ子の深さ 100,000、WASM（`--target wasm`）では呼び出しの深さ 10,000・値の入れ子の深さ 10,000 です。`shiki run --target js` とビルドしたモジュールをプログラムとして動かす `node` は 256 MiB のスタックを持つワーカーで `main` を動かします。モジュールを `import` して呼ぶときはエンジンのスタックが先に尽きることがあり（`node` の既定ではおよそ 4,000 段）、そのときも実行中の関数か式の位置で `SHK-R005` になります。`shiki run` は `wasm`、`wasip2`、`wasm-gc` のモジュールを 256 MiB のスタックで動かします。ビルドしたモジュールを自分で動かすときの設定は [Wasm エンジンとスタック](../targets/#wasm-エンジンとスタック) を参照してください。`shiki` コマンドは深い再帰と値のために 1 GiB のスタックを予約したスレッドで動きます。インタプリタは、深い再帰の底で深い値を比較・ハッシュ・表示・解放しても止まりません。ネイティブの生成プログラムも 1 GiB のスタックで動き、局所変数の多い関数を深く再帰してスタックの残りが 128 MiB を切ると、上限より浅いところでも最後に入った関数の定義の位置で `SHK-R005` になります（[ADR 0159](https://github.com/ks250206/shiki-lang/blob/main/specification/0159-stack-headroom-for-values.md)）。

`SHK-B001` は未対応のターゲット、`SHK-B002` はツールチェーンの不足やビルド・起動時の失敗を示します。

`SHK-B003` は互換性の基準が読み取れない場合や、仕様上の差分が検出された場合に返ります。

`SHK-B004` は `--explain` の注記で、Native または WASI（`--target wasm`）のコード生成方式を示します。エラーではありません。対応していないプログラムのビルドは `SHK-B001` で止まり、別の方式には切り替わりません。

`SHK-B005` も `--explain` の注記で、配列・Map・Set・キュー・構造体の更新が上書きでなくコピーになる箇所と、その理由を示します。JSON では `copy` フィールドに `variable`、`update`、`reason`、`related` が入ります。

`SHK-B006` はコンパイラ自身の不具合で、生成した中間コードが検証に通らなかったことを示します。プログラムの誤りではありません。`--pipeline auto` でも別の方式には切り替えず、ここで止まります。メッセージの末尾にある検証器の詳細を添えて報告してください。

`SHK-B007` は警告で、ネイティブまたは WASI Preview 1（`--target wasm`、`--target` 省略時を含む）のビルドに非推奨の `--pipeline legacy`（または `SHIKI_PIPELINE=legacy`）を指定したことを示します。ビルドは成功しますが、生成物は直接出力ではなくインタプリタとソース本文を同梱したものです。移行の手順は [ビルド](../../guide/build/#インタプリタを同梱する方式は非推奨) を参照してください。

`SHK-B008` も `--explain` の注記で、`newtype` の条件や `invariant` の実行時検査を省いたか残したかと、その理由を示します。エラーではありません。[実行時の検査が省かれる場所を確かめる](../../guide/checked-records/#実行時の検査が省かれる場所を確かめる) を参照してください。

`SHK-B009` は警告で、`--target js` の公開関数からジェネリックな `pub fn` を除いたことを示します。ビルドは成功します。JavaScript から使うには、具体的な型で呼び出す `pub fn` を用意してください。公開できる関数がほかになければ、警告ではなく `SHK-B001` のエラーになります。

## JSON と終了コード

```sh
shiki check sample.shiki --format json
shiki check sample.shiki --all --format json
shiki doctor --format json
```

`--format json` の診断は `code`・`message`・`span`（`file`・`startByte`・`endByte`）に加えて、ソース上の位置を持つものには lint の JSON と同じ 1 から数える `line`・`column`・`endLine`・`endColumn` が入ります（形式は `specification/diagnostic.schema.json`）。テキストの診断は `file:line:column: error[CODE]: message` の 1 行で、標準エラーが端末のときはその下にソースの行と範囲を示す `^` を表示します。環境変数 `SHIKI_EXCERPT=1` で端末以外でも表示し、`SHIKI_EXCERPT=0` で端末でも表示しません。

`shiki doctor --format json` は対応表の JSON に `commit`、`stage2Embedded`、`primaryPipeline`、`warnings`（Stage 0 ビルド時は公式配布 CLI との違いを警告）と `environment` 配列を加えます。各要素の `name` はツール名、`status` は `found`・`missing`・`outdated`（`node` が 24.2 未満、または `wasmtime` が 51.0.0 未満の場合）・`unknown`（`wasmtime --version` の出力を解釈できない場合）、`detail` は版または入手方法です。情報表示のみで、ツールがなくても終了コードは `0` です。`shiki prove` は Z3 が見つからないとき、`z3 not found on PATH; install Z3 (e.g. apt install z3)` のように入手方法を示します。

JSON の出力先は次のとおりです。`--format json` を受け付けるコマンドでは、`--json` も同じ意味になります。

- 結果は標準出力に 1 つの JSON として書きます。`shiki test --format json` の集計と `--list` の一覧も標準出力なので、`shiki test --format json | jq .` のように渡せます。
- 診断は標準エラーに 1 行に 1 件の JSON で書きます。`shiki test` の失敗の診断もここに出ます。
- `shiki check --format json` は成功すると標準出力に `{"command":"check","diagnostics":[],"schemaVersion":1,"status":"ok"}` を書きます。失敗すると標準出力は空で、標準エラーに診断が出ます。

`--all --format json` は診断ごとに1行の JSON を標準エラーへ書きます。機械処理には [診断スキーマ](https://github.com/ks250206/shiki-lang/blob/main/specification/diagnostic.schema.json) を使えます。`span.startByte` は0始まりのバイト位置で、`span.endByte` の直前までが対象です。日本語を含むソースでは文字数とバイト数が一致しないことに注意してください。

終了コードは成功時に `0`、診断があるときに `1`、コマンドの使い方に誤りがあるときに `2` です。`--target` の値が正しくない場合も、ソースを読む前に `2` で終わります。`wasi` という値はなく、`wasm`（WASI Preview 1）か `wasip2`（WASI Preview 2）を指定します。使い方の誤りでは、具体的な理由（と該当コマンドの書式）だけを表示し、`run \`shiki --help\` for usage` で全体の使い方を案内します。引数なしの `shiki` は全体の概要を標準エラーに表示して終了コード `2` で終わり、`shiki --help`（`-h`）・`shiki help`・`shiki help --all`、および `shiki help COMMAND` と各コマンドの `--help`（`-h`）は標準出力に表示して終了コード `0` で終わります。`shiki plot` の使い方の誤り（未対応の拡張子や範囲外の `--dpi` など）も `error: ...` と書式を表示して `2` で終わり、図を出すプログラムの誤りは `check` と同じ `file:line:column: error[CODE]: message` の形で `1` です。`shiki fmt` などの失敗は `error: ` で始まる 1 行で示します。出力先のパイプが閉じられたとき（`shiki doc file.shiki | head -1` など）は、メッセージを出さずに終了コード `0` で終わります。

`shiki build` と `shiki plot` の出力（`.js`・`.js.map`・TypeScript のパッケージ・`.wit`・Python のバインディングと共有ライブラリ・図など）は、一時ファイルに書いてから置き換えますが、権限は通常の新しいファイルと同じく umask に従います（umask `022` なら `0644`、実行ファイルと共有ライブラリは `0755`）。

`--policy` のファイルが読めない・不正な場合は、プログラムではなくポリシーのパスを示して `SHK-I005` を報告します。ポリシーで許可されていない操作の `permission denied: …` には、`--stdin` や `--policy FILE` の `files` など、許可に必要な指定を続けて表示します。`--stdin` は interpreter ターゲットの `run` だけ、`--` に続くプログラム引数は interpreter・js・native と Stage 2 の wasm ターゲットが受け付けます。`--policy` は interpreter と js ターゲットの `run`・`profile`、`run --target native`、`--target wasm` を指定した `run`・`build`・`bench`、`check` が受け付けます。ネイティブではファイルの権限（`files`・`read_root`・`create_root`・`modify_root`・`file_limit`）、乱数の `random`、環境変数の `environment` を読みます。Stage 2 のネイティブビルドは[ほかのホスト操作の許可](../../guide/build/#ホスト操作とポリシー)も受け付けます。WASI ではファイルの権限、`environment`、`clock`、`random`、`timeout_ms`、`system` の `platform` を読み、`network` などの通信の許可は `--target wasip2` だけが受け付けます。ほかのキーがあると `SHK-I005` で止まります（[ADR 0358](https://github.com/ks250206/shiki-lang/blob/main/specification/0358-wasi-host-operations.md)、[ADR 0183](https://github.com/ks250206/shiki-lang/blob/main/specification/0183-aot-files-and-task-handlers.md)、[ADR 0188](https://github.com/ks250206/shiki-lang/blob/main/specification/0188-aot-random-bytes-and-uuid.md)、[ADR 0209](https://github.com/ks250206/shiki-lang/blob/main/specification/0209-native-cli-and-environment.md)）。`shiki check --policy FILE` は、データベース名と文の名前を文字列リテラルで書いた `Db.*` の呼び出しをポリシーの `databases` と照合し、合わなければ `SHK-I006` を報告します（[ADR 0210](https://github.com/ks250206/shiki-lang/blob/main/specification/0210-database-policy-check.md)）。

Stage 2 が必要なパッケージも、既定の `shiki run --policy FILE` で実行できます。この実行先が行う外部操作は標準出力への表示だけです。ファイルや通信などを使うプログラムは、実行を始める前に `SHK-B001` で拒否し、`--target native` を案内します。

`main` の戻り値の型は `Unit`、`Result[T, E]`、`Option[T]` のいずれかです。`Err(e)` または `None` を返すと、どのターゲット（interpreter・wasm・native・js）でも `SHK-R011` を報告して終了コード `1` になります。`Ok(_)` と `Some(_)` は成功です。それ以外の型（例えば `fn main() -> Int`）は終了コードとしては使わず、検査時に `SHK-T002` で拒否します（[ADR 0114](https://github.com/ks250206/shiki-lang/blob/main/specification/0114-main-result-exit-status.md)）。

## 使用中のコンパイラを確認する

配布版の `shiki` は単一の実行ファイルに Stage 2 を組み込みます。`shiki --version --verbose`、`shiki --version --json`、`shiki doctor --format=json`、または `shiki abi` の `stage2Embedded` / `primaryPipeline` で確認できます。通常の Cargo ビルドでは Stage 0 を使い、`shiki doctor` が配布版との違いを警告します。復旧時は `shiki --frontend stage0 check app.shiki` または `SHIKI_FRONTEND=stage0` を指定します。開発時は `SHIKI_STAGE2_BIN` で信頼できる外部 Stage 2 を選べます。

Stage 2 がソースを検査した後、既定のインタープリター実行、パイプライン指定と記録、ポリシー、監視、厳密な証明、言語バインディング、拡張ランタイムは Rust の Host Bridge が担当します。この経路では Rust 側でも再検査することがあります。`mcp`（`shiki_inspect` / `shiki_patch`）・`inspect`・`patch`、および `repl` の `:type` 問い合わせは Stage 2 の `analysis` Query API を経由して Phase 17 構文を扱います。`prove` の VC 生成・`repl` の評価・`notebook`・`playground`（Stage 0 Wasm）・`debug`・`profile`・`fuzz` は段階移行中で、未移行の `requires_stage2` 構文を旧 Stage 0 検査器へ黙ってフォールバックせず、明示的な診断（Stage 2 有効時は `SHK-B001`、Stage 0 のみビルドおよび Stage 0 Wasm Playground では `SHK-B002`）で停止します。パッケージ編集・環境確認はホストが直接処理します。単体の Stage 2 は既定でネイティブ実行します。

[ADR 0310](https://github.com/ks250206/shiki-lang/blob/main/specification/0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) / [ADR 0389](https://github.com/ks250206/shiki-lang/blob/main/specification/0389-requires-stage2-routing-and-diagnostics.md) / [ADR 0390](https://github.com/ks250206/shiki-lang/blob/main/specification/0390-stage2-versioned-query-api-and-bundle-effects.md) / [ADR 0408](https://github.com/ks250206/shiki-lang/blob/main/specification/0408-phase17-remaining-subcommands-stage2.md)
