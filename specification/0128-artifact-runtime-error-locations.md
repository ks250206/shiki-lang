# ADR 0128 — ビルドした成果物の実行時エラーを file:line:col で表示する

採用。対象は `shiki build` が作るネイティブの実行ファイル、WASM モジュール（WASI で実行したとき）、JavaScript モジュール（`node` でプログラムとして実行したとき）。`shiki run` の表示、エラーコード、終了コード、`--format json` の出力は変えない。

## 背景

ガイドの「エラー」は「実行時エラーの表示はどの実行先でも同じ」としている。`shiki run` はどのターゲットでも `b01.shiki:2:11: error[SHK-R001]: integer overflow` と表示するが、これは CLI が子プロセスの出力 `0:60:65: error[...]`（ファイル番号と開始・終了のバイト位置）を読み替えた結果だった。`shiki build` の成果物を直接実行すると、ネイティブと WASM はこの内部形式のまま表示し、JavaScript は捕捉されない `Error` としてスタックトレースを出していた。panic・契約違反・`unwrap`・`main` が返した `Err` など、すべての実行時エラーが対象である。

## 決定

- **表を埋め込む**: 成果物は、読み込んだ各ソースファイルの表示用のパス（`shiki build` に渡したパスと、そこから解決したモジュールのパス。`shiki run` が表示するものと同じ）、各行の先頭のバイト位置、複数バイトの文字の位置と長さ、ファイルの長さを持つ。ソースの本文は埋め込まない。
- **表示**: 実行時エラーは `パス:行:列: error[コード]: メッセージ` を標準エラーに 1 行で出し、終了コード 1 で終わる。行と列は `shiki run` と同じ規則（行は `\n`・`\r\n`・`\r` で区切り、列は文字単位、どちらも 1 から）で、同じ位置を指す。
- **JavaScript**: `node app.mjs` のように実行したとき（`import.meta.main`）だけ、`main` が投げた Shiki の実行時エラーを捕捉して同じ形式で出し、`process.exitCode` を 1 にする。`import` してライブラリとして使うときは従来どおり `Error`（`code` と `span` を持つ）を投げる。Shiki の実行時エラーでない例外はそのまま投げ直す。
- **`shiki run` との関係**: `shiki run` は従来どおりバイト位置を受け取って自分で読み替える（`--format json` がバイト位置を出すため）。そのために子プロセスに環境変数 `SHIKI_RUNTIME_SPANS=bytes` を渡し、成果物はこの変数があるときだけ内部形式で出力する。表に無いファイル番号の位置も内部形式で出す。

## 実装

- CLI（`crates/shiki-cli/src/backend.rs`、`javascript.rs`）が診断と同じ `line_starts` で表を作る。ネイティブと WASM は `Checked::lower_located`・`lower_native_located` が生成する Rust に `SHIKI_SOURCES` と `shiki_located` を加え、完全なランタイムの `fail` と direct 経路の `trap` が使う。JavaScript は生成モジュールの最後に `$sources` を置き、`runtime.mjs` の `reportFailure` と `locate` が使う。`Checked::lower`・`lower_native` は空の表で従来の出力を保つ。

## 試験

`backends.rs` の `built_artifacts_report_runtime_errors_with_source_positions` で、非 ASCII の文字を含む行のオーバーフロー（完全なランタイムと direct 経路）、インポートしたモジュールの中の失敗、`main` が返した `Err` について、ネイティブの実行ファイル、WASI で実行した WASM、`node` で実行した JavaScript の標準エラーと終了コードが `shiki run` と一致することを確かめる。
