# ADR 0390 — Stage 2 の版管理された問い合わせ API（`module-info` / `analysis`）と `Bundle::effects` 移行

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#732](https://github.com/ks250206/shiki-lang/issues/732)（親 Epic #717、依存 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、後続 #720 / #745 / #733 / #749）。Stage 2 問い合わせ層（`compiler/query.shiki`、`compiler/main.shiki`）と Rust ホスト橋渡し（`crates/shiki-cli/src/stage2_query.rs`、`crates/shiki-cli/src/compiler_host.rs`、`crates/shiki-cli/src/frontend.rs`、`crates/shiki-cli/src/package/bundle.rs`）。

## 背景

[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) により Stage 0（`specification/stage0-seed.json` の 33 Rust ファイル）が凍結された後も、`crates/shiki-cli/src/package/bundle.rs` の `Bundle::effects` は凍結済みパーサー `shiki_syntax::module_info` を直接呼び出していた。そのため次の問題があった。

1. Phase 17 の新構文（`dyn Generic[Int]`・`const N`・Stage 2 専用構文等）を含むライブラリを依存として `shiki lock`、`shiki publish`、`shiki sbom`、`shiki mirror`、`shiki add`、および `--locked --offline` で検証すると凍結パーサーが失敗する（v0.11 P0 ブロッカー）。
2. `lsp`（#720）・LSP デーモン（#745）・`lint` / `doc`（#733）・`policy explain`（#749）がそれぞれ個別にソースを再解析すると、診断・型・参照・元ソース位置の対応が分散し、`specialize`・マクロ・`@derive` 変換後のバイト範囲がずれる危険がある。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json`）は一切変更しない。

### 1. 第 1 段 `module-info`（`schemaVersion: 1`、非実行）と `Bundle::effects` 移行

- **非実行の静的抽出**: `compiler/query.shiki` に `module-info` を追加し、`parser.specialize_mapped` + `parser.parse_syntax` のみを用いて公開シンボル（`publicTypes` / `publicValues` / `publicMacros`）、全宣言名（`types` / `values` / `macros`）、および宣言エフェクト（`declaredEffects`）を返す。`comptime` 評価・マクロ展開・利用者コードの実行は一切行わない。
- **版管理 JSON スキーマ（`schemaVersion: 1`）と厳格検証**:
  - 要求の `modules` は 1 件以上必須（空配列は構造化エラーで拒否）、`schemaVersion` は整数 `1` を厳格に要求する。
  - 正常時: `{"schemaVersion":1,"ok":true,"modules":[...],"declaredEffects":[...],"error":null}`（`ok: true` では `error: null`、要求パス集合と 1 対 1 一致、重複なし、トップレベル `declaredEffects` がモジュール別集合の昇順・重複除去和集合と完全一致することを Rust 側でも検証する）。
  - 失敗時（fail-closed）: `{"schemaVersion":1,"ok":false,"modules":[],"declaredEffects":[],"error":{"path":...,"code":...,"message":...,"span":{"start":...,"end":...}}}`
- **Edition 2026 エフェクト完全互換**: 複数行 `effects\n{ ... }`、多段ネスト関数（`outer -> middle -> inner`）、および `@describe("...") { @test fn ... }` ブロック内の宣言エフェクトをすべて抽出し、`shiki_syntax::module_info` と 100% 一致させる。
- **`Bundle::effects` 移行**:
  - `crates/shiki-cli/src/stage2_query.rs` に型付きデシリアライザと問い合わせ橋渡しを配置し、埋め込み Stage 2（インプロセス実行）、単独 Stage 2（`SHIKI_STAGE2_BIN`）、Stage 2 ホストコールバック内（`\0graph:` / `\0locked:` からの再入回避サブプロセス実行）、および標準入出力 JSON 呼び出しを統一的に扱う。
  - `Bundle::effects` はバンドル内の全モジュールを一括で `module-info` へ問い合わせ、組込みエフェクト集合（`shiki_syntax::EFFECTS`）で正規化する。既存の Edition 2026 ソースでは `shiki_syntax::module_info` と完全に一致するエフェクト集合を返し、既存の `shiki.lock` は `--locked --offline` でそのまま有効となる。`shiki add --path` でも `shiki.toml` 書き換え前に `Bundle::effects` を検証し、抽出失敗時はマニフェストを変更せずエラー終了する。
  - **Fail-closed**: 構文エラー・スキーマ不一致・応答不整合（空 `modules`・パス欠落/重複・和集合不一致）・Stage 2 異常終了・空応答のいずれでも `effects: none (pure)` へ握りつぶさず明示エラーを返す。
  - **Stage 0 のみビルド**: Stage 2 が利用できない（または `--frontend stage0` 指定の）ビルドでは、Stage 2 / Phase 17 構文を含むソースを `stage2_detect::stage0_only_reason` で検出し配布版 CLI（Stage 2 込み）が必要である旨の明示エラーを返す一方、通常の Edition 2026 ソースは従来通り `shiki_syntax::module_info` で動作させる。

### 2. 第 2 段 `analysis`（`schemaVersion: 1`）

- `compiler/query.shiki` に `analysis` を追加し、インメモリ複数モジュールスナップショット（必須フィールド: `schemaVersion: 1`、非負 64 ビット整数の `documentVersion`・`graphGeneration`、1 件以上の `modules: [{ key, path, source }]`。いずれかが欠落・不正な場合は fail-closed エラー）に対して構文回復・名前解決・寛容型検査（`infer.check_all(g, true)`）を実行して版管理 JSON を返す。
- 応答フィールド:
  - `schemaVersion`（`1`）、`documentVersion`（要求値をそのまま返却）、`graphGeneration`（要求値をそのまま返却）、`files`
  - `diagnostics`: `code`、`severity`、`message`、元ソース `span`（`files: []` の要求エラー時は `null`、決して存在しない `file: 0` を返さない）、`related`（定義箇所・先行宣言・所属関数等の関連スパン）、`suggestedFixes`（`"did you mean"` 置換、`pub ` 追加、`let _ = ` 束縛、`effects { ... }` 付与などの元ソース編集案）
  - `symbols`: `name`、`kind`（`newtype` を含む）、`visibility`、`file`、`range`（`Method` CST ノードを含む宣言全体）、`selectionRange`（識別子）、`signature`、`effects`
  - `types`: 元ソース UTF-8 バイト範囲ごとの解決済み型文字列
  - `references`: 定義スパン（`definition`）から参照スパン一覧（`references`）への対応
- **ファイル番号対応と元ソース UTF-8 バイト範囲への逆写像**:
  - `resolve.load` の DFS import 順ファイル番号を要求配列 `modules` の添字へ明示的に逆写像（`file_map`）し、`resolve.load` 失敗時も一次診断には DFS→要求写像、フォールバック宣言探索（`related` / `suggestedFixes`）には要求順恒等写像を用いることで、要求順と import 順が異なる場合や未使用モジュールを含む場合でも診断・参照・修正・シンボルが常に正しい要求ファイル番号と元ソースバイト範囲を指すようにする。
  - `program.synthetic`（マクロ展開・`comptime` 生成ノード）および `origin.written`（`parser.specialize_marked` による `dyn Generic[...]` 特殊化変換）の双方を経由してすべての範囲を元ソースの UTF-8 バイトオフセットへ復元する。
  - 内部生成型名 `ShikiObjectInstance*` はファイル単位の置換表とモジュール修飾置換表により衝突なく元の記述型名（例: `dyn Show[Int]`・`dyn Display[String]`）へ復元し、ネスト関数のマングル名（`outer$inner`）・局所定数（`NAME%0`）・`newtype` の合成コンストラクタ／`value` ゲッター・`@derive` 由来メソッドはシンボル一覧から除外する。

### 3. CLI 標準入出力モードの終了コード規約

- `shiki module-info` / `shiki analysis` を標準入出力 JSON モードで実行した場合、標準出力には常に単一の有効な JSON オブジェクトのみを出力し、標準エラーへ余分な平文を混在させない。
- 終了コード:
  - `0`: `module-info` で `ok: true` の応答、または `analysis` で有効な要求に対する解析応答（利用者コードの診断有無を問わない）。
  - `1`: 無効な JSON、未対応／欠落 `schemaVersion`、欠落／不正な `documentVersion`・`graphGeneration`、空の `modules: []`、または `module-info` の `ok: false`（構造化 JSON エラーを標準出力へ出力した上で終了）。Stage 0 のみビルドでは `SHK-B002` を出力して終了する。

## 検証

- Stage 0 凍結検査: `python3 scripts/check_stage0_freeze.py`
- 仕様リンク検査: `python3 scripts/check_spec_links.py`
- 回帰テスト: `crates/shiki-cli/tests/selfhost_phase17_query_api.rs` にて Edition 2026 標準ライブラリ・既存 `shiki.lock`（`--locked --offline`）との完全一致、非実行性（`comptime { 1 / 0 }` 未実行）、Phase 17 構文ライブラリの path / git / registry `lock`・`publish`・`sbom`・`--locked --offline`、破損ソースでの fail-closed、Stage 0 のみビルドでの明示エラー、および `analysis` API（`documentVersion`・`graphGeneration`・`related`・`suggestedFixes`・`symbols`・`types`・`references`・`dyn Generic[Int]` / マクロ / `@derive` 経由の元ソースバイト範囲）を Stage 0 のみ・単独 Stage 2・埋め込み Stage 2 の 3 構成で検証する。
