# ADR 0407 — `shiki lint`・`shiki doc` の Stage 2 移行と `--fix` 安全ガード

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#733](https://github.com/ks250206/shiki-lang/issues/733)（親 Epic #717、依存 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) / #732、関連 [ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) / #727）。Stage 2 コンパイラ（`compiler/query.shiki`、`compiler/infer.shiki`）と Rust CLI（`crates/shiki-cli/src/stage2_query.rs`、`crates/shiki-cli/src/development.rs`、`crates/shiki-cli/src/main.rs`）。

## 背景

[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) 以降も `shiki lint` と `shiki doc` は凍結済みの Stage 0 Rust フロントエンド（`shiki_interpreter::check`）に依存しており、次の課題が残っていた。

1. **意味解析の二重化と Phase 17 構文の未対応**: [ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) で `SHK-W011`（`Result` 破棄警告）が Stage 2 側へ導入されたものの、`SHK-W001`・`SHK-W003`〜`SHK-W007`・`SHK-W009`・`SHK-W010` の検出と `shiki doc` の抽出は Rust 側に残っており、`dyn Generic[Int]`・`const N: Nat`・ジェネリックトレイト・`affine struct ... invariant`・`local` 非移動借用などを含むパッケージで `SHK-B001` 拒否やフォールバックが発生していた。
2. **`shiki lint --fix` の変換後スパンに対する書き換え安全性**: マクロ展開による合成スパン（`>= SYNTHETIC`）や、構文特化・文字列補間投影などのソース書き換えを経た非厳密スパンに対して `--fix` が盲目的にバイトオフセットを書き換えると、元のソースを破壊するおそれがあった（例: `let x = wrap_discard!(42)` が `let x = let _ = wrap_discard!(42)` へ破損する）。
3. **`shiki doc` の Stage 2 問い合わせ API 移行**: `shiki doc`（Markdown / JSON）はレガシーの `shiki_interpreter::check` を直接呼び出しており、Stage 2 の版管理問い合わせ API（[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md)）を経由していなかった。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host ABI v2、root `Cargo.lock`、および Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）は一切変更しない。Stage 2 Core インスタンス上限（`<= 8,192`）を維持する。

### 1. `shiki lint` 意味解析・警告発出の Stage 2 集約

- **Stage 2 側（`compiler/query.shiki` / `compiler/infer.shiki`）の責務**:
  - `analysis` 問い合わせ API（`schemaVersion: 1`、後方互換の追加フィールド）が、ファイル 0 の全 lint 規則（`SHK-W001` 未使用引数、`SHK-W003` 未使用ローカル変数・パターン束縛、`SHK-W004` 不要な `mut`、`SHK-W005` 未使用 `import` / 選択 import、`SHK-W006` 未呼び出し非公開関数、`SHK-W007` 到達不能コード、`SHK-W009` 整数範囲網羅後の到達不能 `match` 腕、`SHK-W010` 未ソート `group_by_key` のマップ化、`SHK-W011` `Result` 戻り値の無言破棄）を解析し、警告と修正候補（`suggestedFixes`）を発出する。
  - `AnalysisDiagnostic` に後方互換の任意フィールド `anchor`（`SHK-W001` 等の抑制行アンカー位置）と `spanOrigin`（`"exact"` / `"synthetic"` / `"transformed"`）を追加する。
- **Rust CLI 側（`crates/shiki-cli/src/development.rs`）の責務境界**:
  - `frontend::primary() == "stage2"` のとき、単体ファイル・ディレクトリ・パッケージ・`--workspace` / `-p` のすべての `shiki lint` 経路を直接 Stage 2 `lint_stage2` にルーティングする（`SHK-B001` で拒否せず、レガシー `shiki_interpreter::check` へフォールバックしない）。
  - Rust 側は `// shiki-allow` 抑制および `SHK-W008` 検証、`shiki.toml` の `[lint]` 重大度設定（`allow` / `warn` / `deny`）、ホスト証明カーネル（`shiki_interpreter::kernel::verify`）による定理再検証（不正・循環・前方参照証明は `SHK-K001` で fail-closed）、Stage 2 フォーマッタ経由の `SHK-W002` 検査、`--fix` 安全性検証と適用、テキスト / JSON 出力、終了コード管理のみを担当する。
  - 警告が残ると終了コードは 1 とする。`[lint]` で重大度を指定していない `SHK-W002` だけが残ったときは 0 とし、`--deny-warnings` はすべての警告で 1 とする（v0.14.3、#1137）。
  - Stage 0 のみビルドでは Phase 17 構文パッケージに対して従来どおり `SHK-B002` で fail-closed とする。

### 2. 非厳密・変換済みスパンに対する `shiki lint --fix` の安全拒否

- **Stage 2 のスパン由来分類（`map_loc_exact`）**:
  - マクロ展開や `@derive` 等に由来する合成スパン（`>= SYNTHETIC`）は元呼び出し位置へ逆写像したうえで `spanOrigin: "synthetic"` と標記し、自動修正を付与しない。
  - `origin.Piece` のコピー片（`"c"`）以外（置換 `"r"`・挿入 `"i"`）を跨ぐスパンは `spanOrigin: "transformed"` と標記し、自動修正を付与しない。
- **Rust 側の二重検証と明示的拒否（`validate_stage2_fix_edits`）**:
  - `spanOrigin` が `"synthetic"` または `"transformed"` の診断、範囲外または UTF-8 文字境界外のスパン、重複編集、および文脈不一致（`SHK-W004` で対象が `mut ` でない、`SHK-W011` で挿入位置が行頭/文頭でない、`SHK-W001`/`W003` で識別子先頭でない）をすべて拒否する。
  - Stage 0 ホスト経路でも `original != src`（書き換え・投影済みソース）の `--fix` を明示的に拒否する。
  - 拒否された修正はファイルを一切破損させず、テキスト出力では `note[lint-fix-skipped]`、JSON 出力では最終書き換え後の正確な行・列を持つ `skippedFixes` 配列に理由付きで報告する。一括適用後の Stage 2 再解析が失敗した場合（例: 名前付き引数で呼ばれる関数の未使用引数リネーム）は候補修正を個別に再試行し、安全な厳密スパンの修正のみ適用を続行して失敗した修正を `skippedFixes` へ記録する。なお自動修正を持たない警告（`SHK-W006` / `SHK-W007` / `SHK-W009` / `SHK-W010`）は非厳密スパンであっても `skippedFixes` を発出しない。

### 3. `shiki doc`（Markdown / JSON）の Stage 2 問い合わせ API 移行

- **`AnalysisResponse.docs`（`schemaVersion: 1` の後方互換追加フィールド）**:
  - `compiler/query.shiki` の `extract_docs_json` が、ファイル 0 の公開項目（`struct` / `affine struct` / `newtype` / `enum` / レコード列挙子 `variant` / `trait`（ジェネリックトレイト含む） / `type` 別名 / `pub effect`）、`///` ドキュメントコメント（`\r` / `\r\n` / `\n` および列 0 コメント対応）、非公開フィールドを `/* private fields */` で隠蔽した正確なシグネチャ、可視性、構造体 `invariants`、関数の `requires` / `ensures` / `decreases` 契約・効果行・推論型、および `pub import` の推移的再公開（`pub effect` を含む、`from` / `declaredIn`）を抽出する。定理については Stage 2 自体は `kernel_checked` を主張せず（`unchecked` / `assumed`）、`doc_stage2` がホスト証明カーネル（`shiki_interpreter::kernel::verify`）を実行して `SHK-K001` 検証および正確な `kernel_checked` / `assumed`・使用公理リストを確定する。
- **CLI の JSON（`schemaVersion: 2`、v0.14.3、#1177）**:
  - 版 1 は、モジュールが 2 つ以上あるときだけ `name` にモジュール名を付けた（`el` が `lib.el` になる）。モジュールを足すと既存の行が変わるので、版 2 は `functions`・`types`・`constants`・`reexports` の全行に `name`（モジュールの中での名前）、`module`、`qualifiedName`（`module.name`）を常に書く。
  - 複数モジュールでの `name` の意味が変わるため版を上げる（ADR 0421 と同じ基準）。版 1 の複数モジュールの `name` は `qualifiedName` と同じ値である。`--workspace` の `members` とトップレベルの集計も同じ行を使う。`theorems` の行と Markdown の見出し、`compiler/query.shiki` の `analysis`（版 1）は変えない。
- **CLI ルーティングと fail-closed**:
  - `frontend::primary() == "stage2"` のとき、単体ファイル・パッケージ・標準ライブラリ（`std.*`、プロバイダパッチ適用しつつ内部ヘルパをドキュメントに漏洩させない）・`--workspace` / `-p` のすべての `shiki doc` 経路を Stage 2 `doc_stage2` にルーティングし、`shiki_interpreter::check` を呼び出さない。また組み込み `Bytes` / `ByteBuf`（`std.octets`）および `BroadcastRecv`（`std.sync_events`）の隠しプレリュードを `gather_analysis_modules` で自動供給する。
  - Stage 0 のみビルドでは Phase 17 構文パッケージの `shiki doc` を `SHK-B002` で fail-closed とし、Edition 2026 パッケージの既存出力とテストを完全維持する。

## 検証

- Stage 0 凍結検査: `python3 -B scripts/check_stage0_freeze.py`（33/33）
- 仕様リンク検査: `python3 -B scripts/check_spec_links.py`
- コンパイラ自己検査・単体テスト: `shiki check compiler/main.shiki`、`shiki fmt --check compiler`、`compiler/query.shiki` 単体テスト
- 統合回帰テスト: `crates/shiki-cli/tests/selfhost_phase17_lint_doc.rs`、`selfhost_phase17_query_api.rs`、`selfhost_phase17_affine_borrow.rs`（`SHIKI_REQUIRE_STAGE2_TESTS=1`）、`selfhost_phase17_m0.rs`、既存 CLI `development` / `manifest_lint_caps` / `quick_wins_batch1..4` / `guide` テスト。
