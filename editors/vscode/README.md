# Shiki Language

Shiki（式）の公式 VS Code 拡張です。拡張子が `.shiki` のファイルで構文を色分けし、型情報、補完、定義への移動、診断、保存時の整形を提供します。

1. [GitHub Releases](https://github.com/ks250206/shiki-lang/releases)（または [開発版 CLI の配布ページ](https://ks250206.github.io/shiki-lang/guide/rc/)）から OS に合う配布 ZIP をダウンロード・検証して展開し、中の `shiki`（Windows は `shiki.exe`）に PATH を通します。
2. VS Code のコマンドパレットで「拡張機能: VSIX からのインストール」を選び、同じリリースに含まれる `shiki-lang.vsix` を指定します。
3. 信頼したワークスペースで `.shiki` ファイルを開きます。CLI にパスが通っていない場合は、ユーザー設定の `shiki.executablePath` に実行ファイルの絶対パスを指定し、ウィンドウを再読み込みします。

> **開発者向け（ソースビルド）:** `cargo install --locked --path crates/shiki-cli` は Stage 2 を埋め込まない Stage 0 ビルドをインストールします（`shiki doctor` が警告を表示します）。通常利用では上記の配布アーカイブを使ってください。

## Notebook

`.shiki` を開いてエディタ右上の Notebook アイコン、またはコマンドパレットの「Shiki: Open Notebook」を選ぶと、`shiki notebook serve` を起動して Simple Browser にセルの編集・リアクティブ実行・ウィジェット・保存の画面を開きます。「Shiki: Open Notebook as App」はコードを隠した閲覧用の表示です。サーバーは `127.0.0.1` だけで待ち受け、起動ごとのトークンを持つ URL からしか操作できません。システムのブラウザーで開くには `shiki.notebook.openInBrowser` を有効にします。拡張は新しい npm 依存を追加しません。

[公式ガイド](https://ks250206.github.io/shiki-lang/guide/tools/)に開発環境の構築手順を掲載しています。

## 開発

このディレクトリで `npm ci` と `npm run package` を実行すると、リポジトリの文法定義から VSIX を生成します。`npm test` にはビルド済みの CLI と VS Code が必要です。環境変数 `VSCODE_EXECUTABLE_PATH` がない場合はテストランナーが VS Code を取得します。
