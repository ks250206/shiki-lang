# ADR 0389 — パッケージ全体の `requires_stage2` 二段階判定と Stage 2 診断抜け補完（小さい M0）

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#718](https://github.com/ks250206/shiki-lang/issues/718)（親 Epic #717、関連 #736 / #732）。Stage 2 フロントエンド（`compiler/` の `stage2_req`、`no_alloc`、`local`、`resolve`、`parser`、`infer`、`incremental`、`testing`、`cli`、`main`）と CLI 入口（`crates/shiki-cli/src/` の `stage2_detect`、`frontend`、`compiler_host`、`main`、`assist`）。

## 背景

[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) により Stage 0（`specification/stage0-seed.json` の 33 Rust ファイル）を凍結したまま Phase 17 の言語拡張 A〜G を進めるには、**Stage 2 の検査結果を権威（最終決定）** にする必要がある。

しかし従来は次の課題が残っていた。

1. `crates/shiki-cli/src/frontend.rs` の単独ファイル高速経路が `text.contains("dyn")` などの文字列部分一致と Stage 0 パーサー受理のみで Stage 2 を迂回していたため、Stage 0 で構文受理される `const N: Nat` の値参照（A1）などが Stage 2 を素通りし得る。
2. `compiler/cli.shiki` の `prepare_handoff` が一部の型・名前解決エラーで Rust ホスト（Stage 0）へフォールバックしており、`requires_stage2` 機能の拒否規則を旧検査器が誤って素通りさせる危険があった。
3. すべての `shiki run` を一律 Stage 2 へ切り替えると起動固定費（[ADR 0366](0366-linear-stage2-frontend.md) で約 64 ms 観測）が通常の Edition 2026 実行へ乗る。
4. 未移行コマンド（`lint` / `doc` / `debug` / `profile` / `fuzz` / `mcp` / `inspect` / `patch`）や `shiki test` のホスト専用オプション（`--junit` / `--coverage-lcov` / `-u` / `--failed` 等）、および Stage 0 のみのビルドに対する明示的な fail-closed 経路が未整備だった。
5. Stage 2 の型・名前解決検査器に `SHK-T014`（`@no_alloc`）、`SHK-T015`（値破棄）、`SHK-T016`（`local` 非脱出検査）、`SHK-H001`（未充填 Hole）、`SHK-N003`（小文字バリアント名）の 5 診断が欠けていた。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json`）は一切変更しない。

### 1. パッケージ全体の `requires_stage2` 二段階判定

- **Stage A（入口・保守的候補検出）**: `crates/shiki-cli/src/stage2_detect.rs` で字句トークン列（コメント・文字列を除外）と構文木に基づく判定へ統一し、`text.contains("dyn")` 等の文字列部分一致を撤廃する。
  - `needs_stage2_frontend` は `import`、マクロ/`comptime`/`@derive`、`const` 型引数（`[const N: Nat]`）、`dyn` トークン、Map 更新、`Deque.from`、Phase 17 構文候補、および Stage 0 構文エラーのいずれかがあれば必ず Stage 2 へ送る。
  - 単独ファイルの候補の理由がマクロ/`comptime`/`@derive`/`const` 型引数だけなら、内蔵 Stage 2 の CLI の `run` と `build` は先に Stage B へ問い合わせる（`standalone_need`）。`requires_stage2` でなければ、Stage 2 の検査を通さず従来の高速経路へ戻す。Stage 2 の検査器がまだ受理しない通常のプログラム（`cmp` という名前のフィールドを持つ構造体の `@derive(Ord)` など）を `run` で拒否しないためである。
  - これらを含まない通常の単独ファイル Edition 2026 ソースは従来通り高速経路を保ち、起動固定費を載せない。
- **Stage B（Stage 2 権威確定）**: `compiler/stage2_req.shiki` が `import`・依存先・マクロ展開・`comptime`・`@derive` 生成宣言を含む **パッケージ全体** を検査して `requires_stage2`（および理由文字列）を確定する。
  - モジュール単位の結果（`host_syntax`、`has_dynamic`、`stage2_reason`）は `compiler/cli.shiki` の import キャッシュ（`v2:<host>:<dynamic>:<reason>` 形式）へ永続化する。
  - `has_dynamic` が立つパッケージは `resolve.load_with` / `checked.g.modules` 展開後に必ずパッケージ全体を再検査して確定する。
  - インメモリ問い合わせ（`requires-stage2`）により、ホスト側コマンドからも同一の Stage B 判定を共有する。
- **`tests/` の対象範囲**: 両段階とも、パッケージの `check` / `test` / `bench` では `tests/`（[ADR 0131](0131-package-test-coverage-and-test-names.md)）も検査する。`run` / `build` / `prove` の preflight はホストが `--no-tests` を付け、`tests/` を読み込まない。
  - `tests/` は `tests` という名前の内部パッケージとして依存に加える。`src/` に `tests` モジュールがあるときは、`__shiki_tests`、`__shiki_tests_1`、`__shiki_tests_2`… のうち `src/` のモジュールとも依存の別名とも重ならない最初の名前とし、互いに隠さない。名前はホストが決め、Stage 2 へ渡す（`Fs.list` の応答の `tests-mount:`）。
  - 物理的に同じファイルは、複数の名前で import されても 1 回だけ読み込む（モジュールのキーに `\0alias=<名前>#<パッケージ>` を付ける）。

### 2. 競合検出・fail-closed 経路・`execute_core` 実行

- **権威化（フォールバック禁止）**: `requires_stage2` が真のパッケージでは `prepare_handoff` を常に拒否し、型・名前・エフェクト・所有権・低下の診断を Stage 2 の最終結果とする。
- **`requires_stage2 && requires_host` の競合**: `Simd` / `generator` / `std.sync` 等のホスト必須機能と同時使用された場合は、暗黙フォールバックせず明示的な未対応診断（`SHK-B001`）を返す。
- **`--pipeline legacy` / `--policy` / trace / timeout**: `frontend.rs` の preflight に `--for-host <reason>` を付与し、`requires_stage2` パッケージでは `--pipeline legacy`（`SHIKI_PIPELINE_TRACE` 上も `unsupported` を記録）、非対応出力先の `--policy`、`--timeout-ms`、および強制フォールバック環境変数のいずれでも旧検査器へ流さず明示的に拒否する。
- **`shiki run` / `shiki test` の `execute_core` 経路**:
  - 既定ターゲット（または `--target interpreter`）の `shiki run` は、`requires_stage2` パッケージを既存の `execute_core`（`\0interpreter` Core VM）で実行し、非 `requires_stage2` パッケージは従来のホスト解釈器へ引き渡す。
  - `shiki test` は `requires_stage2` パッケージを `\0test-core`（同一の `execute_core` Core VM）で実行する。
  - ホスト専用テストオプション（`--junit`、`--coverage-lcov`、`-u` / `--update-snapshots`、`--failed`、`--no-capture`、`--timeout-ms`、`--target ...`）やホスト専用テスト属性（`@before_each`、`@after_each`、`@test(...)`）が指定された場合は **1 件もテストを実行する前に** オプション名または属性名を示して停止する。
- **未移行サブコマンドの fail-closed**: `lint` / `doc` / `debug` / `profile` / `fuzz` / `mcp` / `inspect` / `patch`（および `--watch` / `--all`）は Stage A → Stage B 判定を通して `requires_stage2` パッケージを検出し、旧検査器へ流さず明示的に未対応（`SHK-B001`）と返す。
- **Stage 0 のみビルドでの案内**: `SHIKI_STAGE2_DIR` なしビルド等（Stage 2 不在）で Stage 2 構文を検出した場合は、配布版 Shiki CLI（Stage 2 込み）が必要である旨の `SHK-B002` 診断を返す。ただし `f"..."` は、ソースツリーの CLI がソースエミッタで凍結パーサ向けに書き換えるため拒否しない。凍結パーサは補間の先を読めないので、書き換えた後のソースで `requires_stage2` を検査し直し、`const` 型引数の値やジェネリックなトレイト境界を同じファイルで使っていれば `SHK-B002` とする。`SHIKI_FRONTEND=stage0`・`--frontend stage0` で Stage 0 を明示した場合は `requires_stage2` の機能だけを `SHK-B002` とし、その他の構文は従来どおり Stage 0 のパーサが診断する（[ADR 0359](0359-practical-syntax-and-stdlib-additions.md)）。

### 3. Stage 2 診断抜け 5 件の補完

| 診断コード | 実装箇所 | 内容 |
| --- | --- | --- |
| `SHK-T014` | `compiler/no_alloc.shiki` + `compiler/infer.shiki` | `@no_alloc` 関数・トレイト実装の推移的割り当て検査（[ADR 0106](0106-no-alloc.md)） |
| `SHK-T015` | `compiler/infer.shiki` | 効果を持たない式文の値破棄検査（[ADR 0122](0122-discarded-values.md)） |
| `SHK-T016` | `compiler/local.shiki` + `compiler/infer.shiki` | `local` 引数・`let local` 束縛の非脱出検査（[ADR 0252](0252-local-borrows-and-zero-copy-views.md)）。Stage 0 と同じく、コンパイラが加える `<prelude>` は検査しない |
| `SHK-H001` | `compiler/parser.shiki` + `compiler/infer.shiki` | `?name` 型付き Hole の構文解析と期待型診断 |
| `SHK-N003` | `compiler/resolve.shiki` | 小文字で始まる enum バリアント名の拒否 |

`compiler/incremental.shiki` では `@no_alloc` または `local` を含むパッケージに対して全モジュール検査を行い、モジュール横断の推移的検査がキャッシュヒットで抜け落ちないようにする。

## 検証

- Stage 0 凍結検査: `python3 scripts/check_stage0_freeze.py`
- 仕様リンク検査: `python3 scripts/check_spec_links.py`
- 差分・回帰テスト: `crates/shiki-cli/tests/selfhost_phase17_m0.rs` にて 5 診断の Stage 0 / Stage 2 差分一致、二段階 `requires_stage2` 判定（単一ファイル `const N`、依存モジュール、マクロ展開、import キャッシュ）、`execute_core` 経由の `run` / `test`、競合・`--pipeline legacy`・`--policy`・`--timeout-ms`・ホスト専用テストオプション・未移行サブコマンド・Stage 0 のみビルドの fail-closed 挙動を検証する。
