# ADR 0373 — Wasm 3 出力先の最終ゲートと `wasip1` 自動フォールバックの廃止

- **状態** 採択
- **日付** 2026-12-24
- **対象** [#653](https://github.com/ks250206/shiki-lang/issues/653)（Phase 15.5a、Epic [#634](https://github.com/ks250206/shiki-lang/issues/634) 最終ゲート）
- **改訂する ADR** [ADR 0314](0314-zero-runtime-cargo-rustc-build-pipeline.md) のうち、WASI Preview 1（`--target wasm` および `--target` 省略時の既定 `shiki build`）の `auto` がインタプリタと同梱ソースへ自動切替する規則。[ADR 0363](0363-wasm-target-matrix.md) の分母保全と非フォールバック検査を強化する。

## 背景

[ADR 0368](0368-native-aot-default-no-fallback.md)（#591）が `--target native` の既定ビルドからインタプリタ自動同梱を取り除いたあとも、`shiki build`（`--target` 省略時の既定ターゲットは `wasm`）および `shiki build --target wasm` の `--pipeline auto` だけは、直接生成できないプログラムを無言で `shiki.wasm` + ソース本文スナップショットの同梱成果物（`actualRoute = "legacy_fallback"`, `artifact = "bundled_runner"`）に切り替えていた。

その結果、利用者が意識しないまま次の問題が起きていた。

1. **成果物の肥大とソース本文の混入**: 直接生成モジュールは数 KiB〜数十 KiB であるのに対し、同梱ランナーは `shiki.wasm`（約 21 MiB）とソース本文 JSON を埋め込む。
2. **直接生成できるプログラムの誤フォールバック**: `auto` では `direct` フラグが偽になる経路があり、`--pipeline core` では直接生成できるプログラムでも `auto` では同梱ランナーへ落ちていた。
3. **巨大な関数や検証失敗時の無言切替**: `large_wasi_body` ショートカット（50,000 式超）や、キャッシュされた不正モジュールの `validator_rejected` 後の再生成でも、`auto` だけが同梱ランナーへ切り替わっていた。

### 変更前の最小再現（基準コミット `8e23f4f8`）

基準コミット `8e23f4f858016ff8f0cdb646c156e763de06edbe`、Wasmtime `52.0.0 (78604e5c0 2026-12-21)`、Node.js `v26.15.1` での実測は次のとおりである。

```shiki title="simd.shiki"
fn main() effects { Console } {
  println(Simd.splat[Int, 4](1).reduce_add())
}
```

```text title="変更前（8e23f4f8）の既定ビルド"
$ SHIKI_PIPELINE_TRACE=trace.jsonl shiki build simd.shiki -o out.wasm; echo $?
0
$ ls -l out.wasm
22288446 bytes  # ExportSection に "SHIKI_BUNDLE" を持つ同梱ランナー
$ cat trace.jsonl
{...,"actualRoute":"legacy_fallback","reason":"core_unsupported","events":[...,{"by":"host","event":"fallback","permittedBy":"auto","to":"bundled_runner"},{"artifact":"bundled_runner","by":"host","bytes":22288446,"event":"output"}],...}
```

また、プレリュード再試行で直接生成できる `I128` プログラム（`wide.shiki`）でも、変更前は `--pipeline core` が `19,915 B`（`direct`）を出力する一方で `--pipeline auto` が `22,288,436 B`（`legacy_fallback` / `bundled_runner`、約 1,119 倍）を出力していた。60,000 式の配列リテラルを持つ `large.shiki` でも、`large_function` イベント後に `22,468,447 B` の同梱ランナーを終了コード `0` で公開していた。

[ADR 0363](0363-wasm-target-matrix.md) のベースライン測定（`d4419f37`）では、`wasm` で合計 300 件の自動フォールバック試行（同梱公開 252 件、同梱側拒否 48 件：`required_ok` 277 件、`required_runtime_error` 2 件、`intentional_unsupported` 21 件）が記録されていた。

## 決定

### 1. 全入口からの自動 `wasip1` フォールバック廃止

`shiki build`（`--target` 省略時および `--target wasm` 明示時）の既定経路（`--pipeline auto` / `SHIKI_PIPELINE=auto`）は、すべての入口で `shiki.wasm` + ソース本文の自動同梱を禁止する。

| 指定 | 直接生成できるとき | 直接生成できないとき |
| --- | --- | --- |
| `auto`（既定） | 直接 Wasm モジュール（`actualRoute = "core"`, `artifact = "direct"`） | 元ソース位置付きの `SHK-B001` で終了コード `1`。成果物を書かず、古い成果物も残さない |
| `core` | 同上 | 同上 |
| `legacy` | `shiki.wasm` + ソースを同梱し、警告 `SHK-B007` を標準エラーへ出力（終了コード `0`） | 同左（`check_bundle(true)` が拒否するホスト操作は `SHK-B001` 等で終了コード `1`） |

監査し、自動フォールバックを排除した全経路は次のとおりである。

1. **通常の直接コード生成拒否**（`crates/shiki-cli/src/main.rs`, `crates/shiki-cli/src/pipeline.rs`）: `cmd == "build"` かつ `backend == "wasm"` では `direct = true` を `auto`・`core` の両方で有効にし、`pipeline::use_wasm_build_runner()`（明示的 `--pipeline legacy` / `SHIKI_PIPELINE=legacy` のみ真、`SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` では偽）が偽の `build` は `pipeline::enter_runner` が必ず `actualRoute = "unsupported"` + `SHK-B001` で拒否する。
2. **`--target` 省略時の既定 `shiki build` と出力先解決**（`frontend.rs::wasm_build_destination`, `main.rs`）: `target.unwrap_or("wasm")` でポリシー検査、巨大関数検査、直接生成、拒否処理、古い成果物削除を一貫して `wasm` として扱う。出力先解決は `compiler/cli.shiki` と一致させ、パッケージ／`shiki.toml`／ディレクトリは `target/main.wasm`、単体 `.shiki` は `<stem>.wasm`、明示 `-o` はその指定先とする。
3. **WASI Preview 1 ネットワーク拒否の位置保全**（`compiler/wasmgc.shiki`, `compiler/main.shiki`, `crates/shiki-cli/src/backend/wasip2.rs`, `crates/shiki-cli/src/compiler_host.rs`, `crates/shiki-cli/src/backend.rs`）: `--target wasm` で `Http.get`・`Tcp.exchange` 等の WASI ネットワーク操作を呼ぶ場合、IR 段階およびリンク段階で操作名と元ソース位置（`Span::default()` に潰さない）を保持した `SHK-B001` を返す。
4. **巨大関数ショートカット**（`frontend.rs::large_wasi_body`, `main.rs`）: 50,000 式超の単一関数を含む `build` は、`auto`・`core` とも `large_function` イベントを元関数名のバイト範囲で記録したうえで `SHK-B001`（`function exceeds direct WASI expression budget`）で拒否し、同梱しない。
5. **検証器拒否（`validator_rejected`）とキャッシュ経路**（`compiler_host.rs`, `main.rs`）: Stage 2 出力やキャッシュ済みモジュールが `wasmparser::Validator` に通らずホストへ引き渡された場合も、`auto` は `core` と同じ直接再生成を行い、再生成できない場合は `SHK-B001` で終了する。同梱ランナーは増分キャッシュへ書き込まない。
6. **プロバイダー利用プログラム**（`compiler_host.rs`, `provider_link.rs`）: `std.crypto`・`std.regex`・`std.compress` 等は直接モジュールへ `shiki_providers.wasm` を静的に結合し（ゲストメモリ 0 とリアクターメモリ 1 を分離）、`shiki:providers` インポートを残さず、`SHIKI_BUNDLE` も持たない。
7. **最下層防御**（`crates/shiki-cli/src/backend/bundle.rs`）: `bundle::publish` 自体が `target == "wasm"` で `!pipeline::use_wasm_build_runner()`（および `target == "native"` で `!pipeline::use_runner()`）であれば `SHK-B001` を返し、テスト用環境変数 `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` でも Wasm ビルドに同梱ランナーを公開できない。

### 2. 失敗したビルドは古い出力ファイルを残さない

Wasm 系ビルド（`--target` 省略、`wasm`、`wasip2`、`wasm-gc`）がホスト側のパッケージ解決エラーや診断エラー（終了コード `1`、usage エラー `2` を除く）で失敗したとき、`frontend::wasm_build_destination` で解決した出力先に前回の WebAssembly バイナリが残っていれば削除する（`frontend::remove_stale_wasm_output`）。これにより、失敗したビルドのあとに古い `.wasm` を成功成果物として誤実行する事故を防ぐ。

安全制約として、通常ファイル（非シンボリックリンク）であり、先頭 4 バイトが WebAssembly マジックヘッダ `\0asm`（`0x00 0x61 0x73 0x6d`）に一致するファイルのみを削除対象とする。`README.md`・`policy.json`・`shiki.toml`・`shiki.lock`・`.shiki` ソースファイル、入力ファイルと同一のパス（正規化後の一致を含む）、シンボリックリンク、およびディレクトリは決して削除しない。

### 3. 明示的 `--pipeline legacy` の維持方針と廃止レビュー条件

- **維持**: `--pipeline legacy` および `SHIKI_PIPELINE=legacy` は削除しない。`shiki build`（`--target` 省略または `--target wasm`）で明示指定された場合に限り、`shiki.wasm` + ソース本文を同梱し、毎回標準エラーへ警告 `SHK-B007`（テキスト形式 `warning[SHK-B007]: ...`、JSON 形式 `{"schemaVersion":1,"severity":"warning","code":"SHK-B007",...}`）を出力する。
- **変更しないコマンド**: `shiki run`（既定インタプリタ）、`shiki test`、`shiki prove` の挙動は変更しない。
- **廃止レビュー条件・非 GC ランタイム利用者評価プロセスと責任者（Epic #634）**:
  - **責任者**: `#653`（Epic `#634` / Phase 15 メンテナー）
  - **見直し条件**: 次の 4 条件をすべて満たした次期メジャー／マイナー版（`v0.10.0` 以降）で、`--pipeline legacy` および `shiki.wasm` ランナー同梱の完全削除を別 Issue で審議する。
    1. 少なくとも 1 リリースサイクルの間、`SHK-B007` 警告付きで運用されていること。
    2. 3 ターゲット Wasm マトリクス（`wasm-gc`・`wasm`・`wasip2`）の必須入力に対する直接生成が CI で継続的に 100% かつ自動フォールバック 0 件であること。
    3. `--pipeline legacy` に依存する回避策報告（GitHub Issues）が未解決で残っていないこと。
    4. **非 GC ランタイム利用者評価（Epic #634）**: WasmGC・Typed Function References・Exception Handling に未対応の旧 Wasm ランタイムや組込み実行環境で `--pipeline legacy` を必要とする利用者が残っていないかを、リリースノート（本リポジトリには追跡管理された `CHANGELOG.md` がないため、`v0.10.0` リリースノートおよび移行ガイドに記載）での告知・GitHub Discussions / Issues でのフィードバック収集期間（最低 1 リリースサイクル）を通じて評価し、継続需要が確認された場合は廃止を延期または代替手段（WasmGC 非対応環境向けの別ターゲット／ランタイム要件更新）を設計すること。

### 4. 必要な Wasm エンジン機能

直接生成した `wasm`（WASI Preview 1）、`wasip2`（WASI Preview 2 コンポーネント）、`wasm-gc` の成果物を実行するには、次の WebAssembly 仕様拡張が必要である。

| ターゲット | 推奨ランタイム | 必須機能 |
| --- | --- | --- |
| `wasm`（WASI Preview 1） | Wasmtime 51+（検証環境: 52.0.0） | GC（`gc=y`）、Typed Function References（`function-references=y`）、Exception Handling（`exceptions=y`）。深い再帰では `max-wasm-stack=268435456` と `--env SHIKI_WASM_STACK=268435456` |
| `wasip2`（WASI 0.2） | Wasmtime 51+（検証環境: 52.0.0） | 上記と同じ Wasm 機能に加え、HTTP/ソケット利用時は `-S http`・`-S inherit-network`・`-S allow-ip-name-lookup`（HTTP プロキシは `wasmtime serve`） |
| `wasm-gc` | Node.js 24+（検証環境: v26.15.1）、モダンブラウザ、Deno、Bun、Cloudflare Workers | WasmGC、Typed Function References、Exception Handling（文字列は既定で `wasm:js-string` または自動 JS ポリフィル、`SHIKI_WASMGC_JS_STRING=off` で純粋 UTF-8 橋渡し） |

### 5. 公開する意図的非対応一覧（Intentional Unsupported）

[ADR 0363](0363-wasm-target-matrix.md) の規則に従い、未実装を意図的非対応へ移してはならない。Phase 15 完了時点で許容する意図的非対応は次の組に限る。すべて `SHK-B001` を元ソース位置付きで報告し、成果物を残さない。

| 操作 | ターゲット | 区分 | 理由 | 根拠 ADR | 期待診断 | 担当 / 見直し条件（`tests/wasm-matrix/manifest.json` と 1:1 対応） |
| --- | --- | --- | --- | --- | --- | --- |
| `Http.listen`、`Http.serve_once`、`WebSocket.accept` | `wasm` | `impossible` | WASI Preview 1 にリスナーソケット API が存在しない | [ADR 0337](0337-wasi-http-and-sockets-components.md) | `SHK-B001` | `#649` / Preview 1 廃止時 |
| `Ai.embed`、`Http.connect`、`Http.get`、`Http3.request`、`Tcp.connect`、`Tcp.exchange`、`WebRtc.loopback`、`WebSocket.connect` | `wasm` | `impossible` | WASI Preview 1 に外向きソケット／HTTP 接続 API が存在しない | [ADR 0337](0337-wasi-http-and-sockets-components.md) | `SHK-B001` | `#649` / Preview 1 廃止時 |
| `Http.listen`、`Http.serve_once`、`WebSocket.accept` | `wasip2:cli` | `out_of_scope` | サーバー待ち受けはホスト（`wasip2:http` の `wasi:http/incoming-handler`）が担う | [ADR 0337](0337-wasi-http-and-sockets-components.md) | `SHK-B001` | `#649` / `wasi:http/proxy` または受信ソケット要件改定時 |
| `Http.listen`、`Http.serve_once`、`WebSocket.accept` | `wasm-gc` | `out_of_scope` | `wasm-gc` ホストはリスナーソケットを提供しない | [ADR 0363](0363-wasm-target-matrix.md) | `SHK-B001` | `#634` / `wasm-gc` ホスト要件改定時 |
| 型付き `std.cli.parse` の `Cli.args` | `wasm-gc` | `out_of_scope` | ホストにコマンド引数の規約がない。WASI 両コマンドは引き続き必須 | [ADR 0457](0457-cli-parse-static-schema.md) | `SHK-B001` | `#829` / Wasm-GC ホストに引数を追加するとき |
| `FileSystem` 効果 | `wasip2:http` | `impossible` | `wasi:http/proxy` world にファイルシステムが存在しない | [ADR 0337](0337-wasi-http-and-sockets-components.md) | `SHK-B001` | `#649` / proxy world 規格改定時 |
| `Sql.query_int`、`Sql.transaction`、`EventStore.load` | `wasm-gc`、`wasm`、`wasip2:cli` | `out_of_scope` | 組み込み SQLite エンジンは Wasm ターゲットの対象外 | [ADR 0363](0363-wasm-target-matrix.md) | `SHK-B001` | `#634` / Wasm 向け DB 拡張設計時 |
| `extern "C"` 静的ライブラリ | `wasm-gc`、`wasm`、`wasip2:cli` | `out_of_scope` | ネイティブ C ABI リンクは Wasm ターゲットの対象外 | [ADR 0350](0350-user-extern-c-ffi.md) | `SHK-B001` | `#634` / Wasm FFI 設計時 |

### 6. 構造的非同梱検証と CI ゲート

ファイルサイズだけでは将来のランナー縮小や大きなデータ配列による誤判定を防げないため、非同梱の検証は `wasmparser` による構造検査で行う（`crates/shiki-cli/tests/pipeline_fallback.rs` および `scripts/wasm_sections.py`）。

- **直接生成 WASI モジュールの構造条件**:
  - `\0asm\x01\0\0\0` モジュールヘッダを持ち、`wasmparser::Validator::new().validate_all` に合格する。
  - `ExportSection` に `SHIKI_BUNDLE` および `shiki_abi_version` を含まず、`_start` を公開する。
  - `ImportSection` が `wasi_snapshot_preview1` を参照し、未解決の `shiki:providers` を残さない。
  - `CustomSection` に `shiki.sites` を持つ。
  - `DataSection` に元の Shiki ソース断片やコメントが埋め込まれていない。
- **埋め込み Stage 2 実測ベースライン（`321bd038`、`program.o` `dfba4eef08c8`、Node `v26.15.1`、Wasmtime `52.0.0`、Z3 `5.5.0`）**:
  - **自動 `wasip1` フォールバック**: 全 1,813 エントリ中 **0 件**（試行 0、同梱公開 0、失敗試行 0 — 基準 `d4419f37` の 300 試行／252 同梱から完全ゼロ化）。
  - `wasm-gc`: `required_ok` 371 / 484（76.7%、変更前 96 / 406 = 23.6%）、`required_runtime_error` 11 / 18、`expected_compile_error` 62 / 88、`intentional_unsupported` 0 / 11。
  - `wasm`: `required_ok` 396 / 474（83.5%、変更前 114 / 396 = 28.8%）、`required_runtime_error` 11 / 16、`expected_compile_error` 63 / 88、`intentional_unsupported` 16 / 23（変更前 0 / 21）。
  - `wasip2:cli`: `required_ok` 399 / 484（82.4%、変更前 116 / 406 = 28.6%）、`required_runtime_error` 11 / 18、`expected_compile_error` 63 / 88、`intentional_unsupported` 6 / 11。
  - `wasip2:http`: `required_ok` 5 / 5（100.0%）、`intentional_unsupported` 1 / 1（100.0%）。
  - `prove`: `proof_only` 4 / 4（100.0%）。公開標準モジュールプローブ: 111 / 111 検証済。
  - 残存ギャップ（`tests/wasm-matrix/baseline/summary.md` に全件記録）は未実装のまま分母に保持しており、`intentional_unsupported` への移管や分母縮小は一切行っていない。
- **CI ゲート**:
  - `scope` ジョブ: `python3 scripts/wasm_matrix.py check --report --no-fallback` を毎実行し、`DENOMINATOR_FLOORS`・固定エントリ表 `tests/wasm-matrix/required-entries.json`（全 1,499 必須エントリの ID・区分・`mode`・`grants`）・`intentional_unsupported` のソース参照および ADR リンク・ベースラインレポートの自動フォールバック 0 件を検証する。
  - `selfhost-wasi` ジョブ: `scripts/bench_wasm.py --check` および `scripts/test_bench_wasm.py Live` で代表 7 プログラムの `core`・`auto` 双方の自動フォールバック 0 件とサイズ予算を検証する。
  - `wasm-matrix`（8 シャード並列、`needs: [scope, selfhost-bootstrap, linux-wasi-test-build]`、`linux-wasi-test-build` が 1 回だけビルドしてアップロードする埋め込み Stage 2 CLI `shiki-linux-wasi-cli` を各シャードが再ビルドなしで再利用）+ `wasm-matrix-gate`（`needs: [scope, wasm-matrix]`、ともに `ci-required` および `scripts/ci_gate.py` へ登録）: 埋め込み Stage 2 で全 3 ターゲット（`wasm-gc`・`wasm`・`wasip2:cli`・`wasip2:http`・`prove`）の全 1,813 エントリ + 111 プローブを実測し、`scripts/wasm_matrix_gate.py --no-fallback --no-regressions` で自動フォールバック 0 件とベースラインからの退行 0 件を毎実行で強制する（残存ギャップ解消後は `--strict` へ昇格する）。
  - `scripts/test_ci_workflow.py` は上記すべてのゲートが `.github/workflows/ci.yml` および `ci-required` に配線され続けていることを検証する。

## 影響

- `shiki build`（既定の `wasm`）で未対応機能を含むプログラムをビルドすると、以前のように 21 MiB 超の同梱ランナーが成功扱いで出力される代わりに、元ソース位置を示す `SHK-B001` で確実に停止する。
- 移行期間中は `--pipeline legacy`（または `SHIKI_PIPELINE=legacy`）で `SHK-B007` 警告付きの同梱ビルドを利用でき、開発実行は引き続き `shiki run` で行える。
