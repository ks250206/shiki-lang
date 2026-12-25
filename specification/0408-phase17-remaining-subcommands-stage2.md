# ADR 0408 — `mcp` / `inspect` / `patch` の Stage 2 移行と `prove` / `repl` / `notebook` / `playground` / `debug` / `profile` / `fuzz` の段階移行設計

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#735](https://github.com/ks250206/shiki-lang/issues/735)（親 Epic #717、依存 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) / #732）。`crates/shiki-cli/src/` の `assist/snapshot.rs`、`assist.rs`、`compiler_host.rs`、`frontend.rs`、`stage2_detect.rs`、`stage2_query.rs`、`repl.rs`、`notebook.rs`、`notebook/serve.rs`、`main.rs`。

## 背景

[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) により Stage 0（`specification/stage0-seed.json` の 33 Rust ファイル）を凍結した状態で Phase 17 言語拡張を進めるため、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) は `requires_stage2` 二段階判定と `run` / `test` の `execute_core` 実行を、[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) は Stage 2 の版管理された問い合わせ API（`module-info` / `analysis`）を整備した。

一方、実行モデルが異なる残りのサブコマンド群には次の課題が残っていた。

1. `mcp`（`shiki_inspect` / `shiki_patch`）・`inspect`・`patch` が [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) 時点では未移行の fail-closed 扱いであり、Phase 17 構文を含むソースで型付き Hole の検査とリビジョン付きパッチ検証ができなかった。
2. `prove` の `\0prove` ホストサービス（`crates/shiki-cli/src/compiler_host.rs`）は Stage 2 検査後に凍結済み Stage 0 パーサー・検査器（`shiki_syntax::load_package_with` / `shiki_interpreter::check`）へ直結しており、`const N` 値参照のように Stage 0 で構文受理される `requires_stage2` プログラムが旧検査器へ黙ってフォールバックする危険があった。
3. `repl`・`notebook`（CLI 一括実行 / `--stdio` / `notebook serve` / Wasm）・`playground`（`wasm32-wasip1` の `shiki.wasm`）は Stage 2 ガードを経由せず凍結済み Stage 0 評価器へ直結していた。
4. `debug`・`profile`・`fuzz` は Stage 0 ツリーウォーク解釈器および Stage 0 損失なし CST パーサーのフックに依存しており、Stage 2 Core 実行基盤および Stage 2 パーサーへの段階的な接続方針が明文化されていなかった。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json`）は一切変更しない。

### 1. サブコマンド別の移行状況と fail-closed 規則

| コマンド / 経路 | 本 ADR での到達点 | Stage 2 有効時の `requires_stage2` 動作 | Stage 0 のみビルド / Stage 0 Wasm での動作 |
| --- | --- | --- | --- |
| `mcp`（`shiki_inspect` / `shiki_patch`）・`inspect`・`patch` | **Stage 2 `analysis` API へ完全移行** | Stage 2 `analysis` で型・診断・Hole・パッチ再検証を実行（旧検査器不使用） | Stage 2 構文は `SHK-B002` で停止、Edition 2026 は Stage 0 で動作 |
| `repl`（`:type EXPR`） | **Stage 2 `analysis` API へ移行** | Stage 2 `analysis` で Phase 17 / Stage 2 式の型を解決して返却 | Stage 2 構文は `SHK-B002` で停止 |
| `repl`（評価 / 宣言） | **段階移行中（fail-closed）** | `SHK-B001` で明示拒否（旧評価器へフォールバックしない） | Stage 2 構文は `SHK-B002` で停止 |
| `prove`（検査＋VC 生成） | **Stage 2 検査統合＋VC 生成 fail-closed** | Stage 2 で型・構文・`SHK-H001` を権威検査後、`requires_stage2` の VC 生成は `SHK-B001` で明示停止 | Stage 2 構文は `SHK-B002` で停止 |
| `notebook`（CLI / `--stdio` / `serve`） | **段階移行中（fail-closed）** | Stage A/B で検出し `SHK-B001` で明示拒否（旧評価器へフォールバックしない） | Stage 2 構文は `SHK-B002` で停止 |
| `playground`（`shiki.wasm` / Wasm Notebook） | **Stage 0 Wasm ガード導入（Stage A 判定・fail-closed）** | —（ブラウザ Wasm は現在 Stage 0 ビルド） | Stage A 検出の Stage 2 構文は `SHK-B002` で明示拒否（マクロ/`comptime`/`@derive` 展開由来の検出にはネイティブ Stage B が必要） |
| `debug` / `profile` / `fuzz` | **ADR 化＋fail-closed 維持** | Stage A/B で検出し `SHK-B001` で明示拒否 | Stage 2 構文は `SHK-B002` で停止 |

### 2. `mcp` / `inspect` / `patch` の Stage 2 `analysis` API 移行

- `crates/shiki-cli/src/assist/snapshot.rs` は `frontend::primary() == "stage2"` のとき、`shiki_syntax::load_package` / `shiki_interpreter::inspect` / `shiki_interpreter::check` を一切呼ばず、[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) の `stage2_query::query_analysis` 経由でスナップショット全体を解析する。
- **非合成・厳密スパン保証**:
  - `analysis` が返す `diagnostics` に `SHK-H001` 以外のエラー（構文・名前・型・エフェクト・`extern "C"` の `SHK-T011` 等）が 1 件でもあれば即座に失敗する。
  - `SHK-H001` 診断および `types` から抽出した各 Hole 位置について、元ソースの該当 UTF-8 バイト範囲が字句レベルで厳密な `?ident` トークンに一致すること（`exact_hole_name`）を検証する。マクロ展開や合成スパン（`start >= SYNTHETIC` 等）に由来する非厳密スパンに対しては `SHK-H002` で fail-closed とし、決して編集を適用しない。
  - `patch` 適用前にもリビジョン（SHA-256）・Hole 位置・置換式の括弧均衡・トップレベル区切り禁止・末尾行コメントによる `)` 飲み込み防止を検証し、適用後のインメモリスナップショットを再度 `stage2_query::query_analysis` で検証して診断 0 件（残存 `SHK-H001` も不許可）の場合のみプレビューを返す。
- Stage 0 のみビルド（`--frontend stage0` 含む）では、Phase 17 / Stage 2 構文に対して `SHK-B002`（配布版 Stage 2 CLI が必要）で停止する。

### 3. `prove` / `repl` / `notebook` / `playground` の段階移行

- **`prove`（[ADR 0309](0309-stage2-unified-cli-packages-and-prove.md) 拡張）**:
  - Stage 2 入口（`frontend.rs`）で Stage A 候補を検出したパッケージは、まず Stage 2 の `check --for-host` プリフライトを実行して Stage 2 権威の型・構文・`SHK-H001` 診断を返し、正常かつ `requires_stage2` なパッケージは `SHK-B001` で停止する。
  - さらに `compiler_host.rs` の `\0prove` ハンドラ（`verify`）でも、`shiki_syntax::load_package_with` / `shiki_interpreter::check` を呼ぶ直前に Stage A および必要時の Stage B（`stage2_query::query_requires_stage2`）検査を行い、単体 Stage 2 バイナリ直接呼び出しを含め旧検査器への黙示フォールバックを完全に遮断する。
  - 将来の Stage 2 VC 生成器（`compiler/solver.shiki` の型付き SMT-LIB 出力への拡張）が整った段階で、`\0prove` は Stage 2 側で生成した型付き VC 断片を Rust 側の Z3 / cvc5 ソルバー実行境界へ渡す構成へ移行する。
- **`repl`**:
  - `:type EXPR` は Stage 2 構文および Stage A 候補式に対して `stage2_query::query_analysis` 経由で型解決を行い、セッション内の先行宣言・`let` 束縛を引き継いで復元済み型名（`dyn Show[Int]` 等を含む）を返す。
  - 式評価・状態付きセッション本体は Stage 2 Core の永続セッション API（インクリメンタルなモジュール追記と状態保持）が未整備のため、`requires_stage2` / Stage 2 専用構文を `SHK-B001`（Stage 0 のみでは `SHK-B002`）で明示拒否する。
- **`notebook`（[ADR 0101](0101-interactive-notebook.md) 拡張）**:
  - CLI 一括実行（`export`）・`--stdio`（`cells`）・`notebook serve`（`Session::execute`）・Wasm（`shiki_notebook_update`）のすべての入口に共通の `notebook::guard_sources` を配置し、`requires_stage2` / Stage 2 構文で旧評価器へフォールバックしない。
  - 将来段階では、セル依存グラフとキャッシュ無効化キーを `stage2_query::query_analysis` の `symbols` / `references` に移行し、各セルの純粋・承認済み実行を `execute_core`（Core VM / JIT）へ段階接続する。
- **`playground`（ブラウザ Wasm）**:
  - 現在の `shiki.wasm`（`wasm32-wasip1`）は Stage 0 Rust クレートのみをコンパイルして配信している。本 ADR では `stage2_detect` を `target_family = "wasm"` でも有効化し、`load_entry`（`shiki_run_poll` / `check` / `run`）と `shiki_notebook_update` で Stage A（字句＋AST）検出による Stage 2 / Phase 17 構文を `SHK-B002` で明示停止する（なお、マクロ・`comptime`・`@derive` 展開後に初めて現れる Stage 2 構文の検出はネイティブの Stage B 判定を要する）。
  - 次段階では、Stage 2 フロントエンド（`compiler/`）を Wasm（`wasm-gc` または WASI Preview 1/2 モジュール）としてビルドし、`docs/src/playground.worker.js` から Stage 2 `analysis` / Core Wasm 実行ワーカーとして読み込むことで、ブラウザ上でも Phase 17 構文の検査・実行・ノートブック評価を段階的に有効化する。

### 4. `debug` / `profile` / `fuzz` の Stage 2 Core 接続アーキテクチャと段階移行計画

`debug`・`profile`・`fuzz` は、実行モデルの違いから次の 3 段階で Stage 2 基盤へ移行する。完了までは `guard_unmigrated_sources` により `requires_stage2` を `SHK-B001`（Stage 0 のみビルドは `SHK-B002`）で厳格に遮断し続ける。

```text
[Stage 2 Compiler (compiler/)]
  ├─ query.analysis (schemaVersion 1) ──▶ mcp / inspect / patch / repl :type  (本 ADR で移行済)
  ├─ parser.parse_recovering (Stage 2) ─▶ [Phase M-Fuzz] shiki fuzz (CST 往復＋スパン不変条件)
  └─ Core IR (verified, debug metadata)
        │
        ▼
  [Core VM / JIT (shiki-interpreter::ir::vm / native_codegen::jit)]
        ├─ Call/Alloc Hook (enter/exit + allocations::totals) ──▶ [Phase M-Prof] shiki profile
        └─ Step/Break/Local-Map Hook (source line + SSA slot map) ▶ [Phase M-Dbg]  shiki debug
```

#### Phase M-Prof: `shiki profile` の Stage 2 Core 接続
- **現行依存**: `shiki_interpreter::Checked::profile_with_allocations`（AST 解釈器の関数呼出前後で `Instant` と `allocations::totals()` を計測）。
- **接続方針**:
  1. `ir::vm::CoreVm` に軽量なオプション計測フック（`CallObserver`: 関数 ID・元ソース `Span`・呼出回数・包含時間 `inclusiveNs`・区間アロケーション `intervalAllocations`）を追加し、計測無効時はゼロコスト分岐とする。
  2. `compiler_host.rs` に `\0profile-core` サービスを追加し、Stage 2 が検証済み Core IR を渡して `CoreVm`（必要に応じて JIT プロファイルカウンタ）で実行し、既存の `schemaVersion: 1` JSON（`backend: "core-vm"`、`loadNs` / `checkNs` / `runNs` / `functions` / `allocations`）を出力する。
  3. ポリシー制約付きプロファイルは `CoreVm` / WASI ポリシー境界と統合し、未対応ターゲット（`--target js` での `requires_stage2` 等）は fail-closed とする。

#### Phase M-Dbg: `shiki debug` の Stage 2 Core 接続
- **現行依存**: `Checked::debug`（AST 式評価ごとに `(Span, depth, BTreeMap<String, String>)` をコールバックし、`--break LINE` / `--steps N` / `--interactive` / `--format json` を提供）。
- **接続方針**:
  1. Core IR の各命令・ステートメント境界に元ソースの `Span`（[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) と同じ `origin` 逆写像済みの UTF-8 バイト範囲）と、スコープ内のソース変数名→Core ローカルスロット対応表（`DebugLocalMap`）を任意のメタデータとして付与する（通常ビルド・bootstrap では出力せず ABI を変えない）。
  2. `CoreVm` のディスパッチループに `DebugObserver`（ブレークポイント行判定・ステップ上限・対話コマンド `[s]tep/[c]ontinue/[q]uit`・ローカル値フォーマット）を接続し、`\0debug-core` 経由で `shiki debug` の既存 JSON / テキスト契約を維持したまま `requires_stage2` プログラムをステップ実行する。

#### Phase M-Fuzz: `shiki fuzz` の Stage 2 移行
- **現行依存**: `shiki_syntax::parse_recovering`（凍結 Stage 0 CST パーサーに対するシード付き変異＋`tree.text(&input) == input` および診断スパン有効性検査）。
- **接続方針**:
  1. Stage 2 の問い合わせ層（`compiler/query.shiki`）にバッチ変異検査または `parse-recovering` バッチ問い合わせ（`schemaVersion: 1`）を追加し、1 回の Stage 2 起動で `iterations` 件の変異入力をまとめて `parser.parse_recovering` へ掛けて損失なし復元とスパン境界不変条件を検証する（1 件ごとにプロセス起動しない）。
  2. `shiki fuzz` は Stage 2 有効時に Stage 2 パーサーを対象とし、Phase 17 構文を含むシードファイルから `SHK-F001` 検出および既存 JSON 出力（`seed` / `iterations` / `rejected` / `accepted`）を維持する。

## 検証

- Stage 0 凍結検査: `python3 -B scripts/check_stage0_freeze.py`
- 仕様リンク検査: `python3 -B scripts/check_spec_links.py`
- 回帰テスト: `crates/shiki-cli/tests/selfhost_phase17_subcommands.rs` および `crates/shiki-cli/tests/selfhost_phase17_m0.rs` にて次を検証する:
  - `mcp`（`shiki_inspect` / `shiki_patch`）・`inspect`・`patch` が Phase 17 構文（`dyn Generic[Int]`・`const N`・`f"..."`・配列スプレッド・複数ファイル・マルチバイト UTF-8）を Stage 2 `analysis` API 経由で正常処理し、合成/非厳密スパン・陳腐化リビジョン・式インジェクションを拒否し、Stage 0 のみビルドでは `SHK-B002` で停止すること。
  - `repl` の `:type` が Stage 2 式を解決し、`prove`・`repl`（評価）・`notebook`（CLI / `--stdio` / `serve`）・`playground`（Wasm ガード）・`debug`・`profile`・`fuzz` がいずれも `requires_stage2` 構文に対して旧 Stage 0 検査器へ黙ってフォールバックせず明示的に `SHK-B001` または `SHK-B002` で停止すること。
