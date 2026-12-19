# ADR 0300 — テスト、ベンチマーク、言語サーバーを Shiki 版に接続する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#501](https://github.com/ks250206/shiki-lang/issues/501)、Epic #455 Phase 5.3
- **前提** ADR 0294–0297、#453 の関数単位の計測

## 探索と実行

Stage 1 は入力ファイルを起点に import を深さ優先でたどる。マニフェストのないディレクトリでは相対パス順に import する仮のエントリーを作る。各モジュールの宣言順に属性を調べ、修飾名の部分一致で選ぶ。Rust 側では TestRole を分け、ベンチマークにテストのフックを付けない。

Shiki 側は検査後、実行用の HIR コピーからテスト指定を外し、Core の関数番号とソース範囲を変えずに対象の名前だけを main にする。元の main は退避する。各実行ファイルを一時ディレクトリ内でリンクし、子プロセスの失敗後も次のテストを実行する。JSON モードでは標準エラーに失敗診断と集計を順に書き、失敗があれば 1 で終了する。絞り込みで外れたテストも skipped として残す。

対象は ADR 0297 の native で実行可能な引数なしの通常のテスト。ケース展開、フック、スナップショット、タイムアウト、パッケージの依存関係解決全般は Rust 版を使う。信頼できる入力だけを実行する。

## 計測

引数なしで Unit を返す `@bench` 関数を 3 回ウォームアップし、既定で 20 回測る。`--iterations N` は 1 以上 10000 以下。単調時計で測り、リンクとウォームアップを除く。標準出力の JSON は schemaVersion 1 の benchmarks 配列で、各行に name、iterations、warmup、meanNs（算術平均）、medianNs（中央 2 値の平均、奇数なら中央の値）、p95Ns（昇順で 0.95 N の切り上げ番目）、opsPerSec（10 の 9 乗を平均 ns で割った値）を持つ。Rust はインタープリター呼び出し、Stage 1 はプロセスの起動と終了を含む。時間の絶対値は直接比較できない。Rust の既存の main と arrays の測定経路も維持する。

Stage 1 ではディレクトリに `shiki.toml` がある場合とマニフェストを直接指定した場合、`src/` 以下の未 import のファイルも探索する。`@bench` が 0 件の場合（絞り込み後を含む）は main を実行せず、テキストでは見出しだけ、JSON では空の `benchmarks` 配列を出力し、終了コード 0 を返す。

## 言語サーバー

ホストは Content-Length フレームをヘッダー 8 KiB、本文 16 MiB に制限して読み、Shiki が JSON-RPC を処理する。didOpen、didChange、didSave、didClose のたびに開いた文書を検査する。編集中の本文をディスクより優先し、同じ通知内の変更を順次適用する。不正な範囲なら通知全体を破棄する。古い版を無視し、解消した診断は空配列で消す。

位置は 0 起点で、UTF-16 の補助平面文字を 2 単位と数える。lexer.source_of のスカラー境界で UTF-8 バイト位置に変換する。parser.parse_recovering の診断を収集し、構文が通れば check.check_package の最初の問題を報告する。定義は defs の参照元と宣言の対応、プレーンテキストのホバーは types の推論結果を使う。Rust 固有の lint 警告や Markdown ドキュメントは対象外。インタープリターで未オープンのファイルを読むには既存のファイル読み取り許可が必要。

## 再現と比較

```sh
cargo build -p shiki-cli --bin shiki
cargo run --locked -p shiki-cli --example stage1 -- ./stage1
cargo test --locked -p shiki-cli --test selfhost_native --test selfhost_tooling
cargo test -p shiki-cli --test selfhost_parser --test selfhost_comptime --test selfhost_check --test selfhost_lower
```

selfhost_tooling は同じ main.shiki と helper.shiki を両方の実行ファイルに渡す。3 件中 2 件成功、1 件失敗（SHK-R003）、helper. で 1 件成功、2 件スキップ。ベンチマークは 2 件、絞り込み後は 1 件。経過時間以外の JSON と測定値の型を比較する。言語サーバーでは定義行の移動、未保存の関数追加、構文・型・効果エラーの発生と解消、日本語と絵文字の範囲置換を同一セッションで検証する。
