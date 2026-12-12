# Shiki Language

Shiki（式）の公式 VS Code 拡張です。拡張子が `.shiki` のファイルで構文を色分けし、型情報、補完、定義への移動、診断、保存時の整形を提供します。

1. [shiki-lang](https://github.com/ks250206/shiki-lang) のルートで `cargo install --locked --path crates/shiki-cli` を実行します。
2. VS Code のコマンドパレットで「拡張機能: VSIX からのインストール」を選び、`shiki-lang.vsix` を指定します。
3. 信頼したワークスペースで `.shiki` ファイルを開きます。CLI にパスが通っていない場合は、ユーザー設定の `shiki.executablePath` に実行ファイルの絶対パスを指定し、ウィンドウを再読み込みします。

[公式ガイド](https://ks250206.github.io/shiki-lang/guide/tools/)に開発環境の構築手順を掲載しています。

## 開発

このディレクトリで `npm ci` と `npm run package` を実行すると、リポジトリの文法定義から VSIX を生成します。`npm test` にはビルド済みの CLI と VS Code が必要です。環境変数 `VSCODE_EXECUTABLE_PATH` がない場合はテストランナーが VS Code を取得します。
