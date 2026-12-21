# ADR 0309 — Stage 2 の CLI、ローカルパッケージと検証

対象は [#528](https://github.com/ks250206/shiki-lang/issues/528)。ADR 0295、0297–0302 のコンパイラ専用プロファイルとホスト ABI を維持する。

## コマンドと信頼境界

引数なしの字句解析、標準入力の `check`、各段階のダンプは従来どおり使える。ファイルを渡した `check`、`build`、`run`、`prove` は同じソース列を検査する。JSON 診断では位置を UTF-8 バイト範囲と、1 から数える行・Unicode スカラー列で表す。使用法の誤りは終了値 2、検査・検証失敗は 1 とする。

ホストは NUL で始まる仮想名をファイル名・プロセス名から区別する。これにより、既存の文字列と配列の ABI でコンパイラ専用サービスを呼べる。生成したユーザープログラムにはこのホストをリンクしない。コンパイラ、リンカー、実行する入力は信頼できるものに限る。

## 入力の解決

ディレクトリまたは `shiki.toml` を指定すると、Rust 版と共通のグラフ処理が TOML、循環、依存先、ロックの整合性を検査する。`--locked` ではロックの欠落や不一致をエラーとする。ロック検査済みの依存ソースはスナップショットから読む。`package.shiki` が依存名をソースルートに対応付け、`cli.shiki` が import 順にモジュールキーと表示名を収集する。`dep` は依存先の `src/lib.shiki`、`dep.util` は `src/util.shiki` を指す。現段階ではローカル path 依存に限り、読み込み元ごとに依存先を探す。複数の異なるルートを指す同名のモジュールは拒否する。

## 出力と実行

- 既定の native は従来のオブジェクト生成とリンクを使う。jit は検証済み Core を Cranelift で実行し、ファイルを生成しない。
- js は ESM 本体と Source Map v3 を生成する。ランタイムの行数をマッピングから除き、Node.js 24 以降で実行する。
- wasm-gc はモジュールを十六進表現でホストに渡す。ホストでバイト列に戻し、Node.js 用のホストと補助モジュールを一時ディレクトリに展開する。
- wasm は専用化した Rust を `RUSTC`（既定値 `rustc`）と `wasm32-wasip1` でコンパイルし、Wasmtime で実行する。出力先と同じファイルシステム上で一時ファイルを置換する。

各ターゲットの対応範囲は既存の Core バックエンドに従う。native のビルドや実行では `@test` を含むモジュールを直接変換できないため、パッケージのテストは `src/cases.shiki` など独立したモジュールに置く。JS と WasmGC でもコレクションの定義が必要なら prelude を追加して再試行する。たとえば `Map[String, Int].insert` の内部演算は両バックエンドで未対応のため、再試行後も `SHK-B001` を返す。`--policy` は共通のポリシー読込処理で検査する。WASI では Rust CLI と同じく `random` だけを許し、ポリシーを複製した専用ディレクトリだけを公開する。ネイティブのユーザー用 Core とテストはコンパイラ専用のファイル・プロセス操作を利用できない。

### Native Core の逐次 `await`（#572）

ユーザー用の native ビルドでは、`async main` から直接 `await` する関数を通常の呼び出しに変換する。`Clock.monotonic_nanos`、`Clock.now_millis`、`Cli.args`、`Cli.stderr`、`Cli.exit`、`Fs.exists`、`Fs.read_text`、`Fs.read_bytes`、`Fs.open_reader`、`Io.read`、`Io.close` は C99 ランタイムで逐次実行する。コンパイラ専用ホストの権限や状態は共有しない。

実行ファイルには `./app --policy policy.json -- input.txt` のように渡す。時計は既定で許可し、`"clock": false` で拒否する。ファイルの読み取りには `files.root` と `files.allow` の `read`、または `read_root` が必要である。相対ルートの基準はポリシーファイルの親ディレクトリとする。`Io.read` は一度に最大 64 KiB と `file_limit` の小さい方まで読み、ファイル全体にはこの制限を課さない。リーダーの別名はカーソルを共有し、EOF、読み取り失敗、明示的なクローズ、最後の参照の解放でファイルを閉じる。

`Task.all` などの並行タスクは逐次化しない。関数ごとに実行方式を切り替えると、呼び出しごとに値の変換とリーダーの所有権・キャンセル状態の受け渡しが必要になるため、実行方式はプログラム全体で選ぶ。`build --target native --pipeline core` とオブジェクト出力では未対応の呼び出し位置で拒否する。`auto` が実行ファイルに同梱ランナーを選んだ場合、`--explain` に `legacy_fallback` と表示する。先行する時計の読み取りだけが変換できても `core` 成功には数えない。

## 証明と再現

`prove.shiki` が検査済みの入力から ADR 0295 の vc1 レコードを列挙する。ホストは参照範囲を検査し、同時に受け取ったソースから検証条件を再生成する。レコードを SMT-LIB として実行しない。Rust 版と共通の Z3 エンジンがタイムアウト、反例、証明不能を処理する。証明に成功した場合だけ終了値 0 を返す。

`cargo test --release --locked -p shiki-cli --test selfhost_cli` で Stage 1 から生成した Stage 2 と Rust CLI を比較する。固定点は `python3 scripts/selfhost_bootstrap.py --release` で別途検査する。
