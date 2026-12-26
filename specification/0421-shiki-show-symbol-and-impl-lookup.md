# ADR 0421 — `shiki show` による宣言と実装元の検索

- **状態** 採択
- **対象** [#794](https://github.com/ks250206/shiki-lang/issues/794)

## 決定

[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) の構文専用 `module-info` は変更しない。[ADR 0407](0407-lint-and-doc-stage2.md) の `doc` と同じ Stage 2 `analysis`（schemaVersion 1）に任意の文字列 `lookup` を追加する。CLI はパッケージの読み取り専用スナップショットと検索名の末尾の識別子を送る。ホスト形式ではバージョン情報 3 要素の直後に `\0show=識別子` を 1 要素追加する。旧バックエンドは要素数の検査で拒否する。

名前解決と型検査が成功した場合だけ、通常の lint・文書抽出の代わりに `lookup` を返す。`items` は同名の宣言と組み込みシグネチャ、`impls` は解決済みの型名とトレイト名を持つ実装宣言、`reexports` は再公開名と宣言名の組を収める。ソース位置は要求中のファイル番号と元の UTF-8 バイト範囲で表す。実装の由来は手書き、組み込み導出、[型付きテンプレート](0400-typed-derive-templates.md) による導出を区別する。外部テンプレートは通常の実装として検査されるので、解決器が対象型に付けた導出引数の位置を使う。

CLI は公開範囲を確認し、宣言元の修飾名で候補と実装を照合する。モジュール内の非公開項目は公開しない。同一パッケージの `pub(pkg)` は参照できる。候補が複数ある場合は修飾名を列挙して失敗する。`Array.map` は検索用の略記で、実際の宣言は `Iterator.map`、呼び出しは `xs.iter().map(f)` である。実行、テストの起動、展開コードや Core の出力は行わない。

短い名前がパッケージ内の非公開の宣言と公開された宣言の両方に一致する場合も、参照可能な候補だけを列挙して失敗する。標準ライブラリは候補を数える前に `doc` と同じ公開 API に合わせる。`std.octets` の `Bytes` と `ByteBuf`、そのメソッドと実装は `std.bytes` に対応付け、プロバイダー内部の補助関数と標準ライブラリの非公開の宣言は短い名前での検索から除く。

解析応答の `items` は型別名に解決先の `aliasTarget`、トレイト実装のメソッドに型引数を含む `implTarget` と `implTrait` を持つ。CLI は `aliasTarget` を `--impls` の照合に使い、`implTarget` と `implTrait` から `<main.Box[Int] as Tag>.tag` や `<main.X as From[Int]>.from` のようにメソッドの修飾名を作る。これは `qualifiedName` と `error.candidates` の両方に使い、同じ文字列を検索名として受け付ける。シェルでは `shiki show '<main.X as From[Int]>.from'` のように引用する。型固有のメソッドの修飾名（例 `main.Cat.name`）が完全に一致する場合は、同名のトレイトメソッドの公開範囲にかかわらず型固有のメソッドを優先する。引数名にはソース中のパターンを使い、コンパイラが挿入した引数は表示しない。

## 出力の互換性

CLI の JSON は解析 API から独立に版管理する。版 1 の共通キーは `schemaVersion`、`query`、`ok`。成功時は `symbol` と `impls`、失敗時は `error`（`code`、`message`、`candidates`）を返す。フィールドの削除や意味の変更には版を上げる。詳細は [日本語](../docs/src/content/docs/reference/cli.md) と [英語](../docs/src/content/docs/en/reference/cli.md) の CLI リファレンスに記載する。
