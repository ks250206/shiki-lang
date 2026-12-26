# ADR 0414 — WASI プロバイダーリアクターのサイズ最適化とドメイン分割

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#791](https://github.com/ks250206/shiki-lang/issues/791)、WASI Preview 1 (`wasm`) と WASI 0.2 (`wasip2`)

## 背景

[ADR 0313](0313-prebuilt-stdlib-provider-archives.md) と [ADR 0357](0357-wasm-compute-provider-policy.md) により、WASI 出力で拡張標準ライブラリを使うプログラムはゲスト（メモリ 0）に `shiki_providers.wasm`（メモリ 1）を静的に結合する。
従来の `shiki_providers.wasm` は標準の `release` プロファイル（`opt-level = 3`、LTO なし、シンボル未削除）で全 10 ドメインを一括ビルドしていたため約 6.97 MB に達し、`std.exact` や `std.regex` だけを使う小規模プログラムでも 6.18 MB 超の Wasm モジュールになっていた。

## 決定

1. **Wasm 専用プロファイル `[profile.wasm-release]`（Step 1）**:
   ワークスペースの `Cargo.toml` に `release` を継承する `[profile.wasm-release]` を追加する（`opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`）。
   ネイティブ向け `release` プロファイル（`libshiki_providers.a` / `shiki_providers.lib`）には一切影響せず、`Cargo.lock` にも新規依存を追加しない。
   `scripts/candidate.py` はさらに外部バイナリ不要の純 Python 処理で残存する非必須カスタムセクション（`name`, `producers`）を除去し、Linux / macOS / Windows 間で同一の出力を得る。
2. **既存 Cargo フィーチャーによるドメイン分割リアクター（Step 2）**:
   `crates/shiki-providers` の既存ドメインフィーチャーと軽量ディスパッチ用フィーチャー `wasm-builtins = ["dep:shiki-syntax"]` により、単独利用の多い 6 ドメインの小型リアクターを追加ビルドする。
   Provider ABI v1（`shiki_provider_v1_alloc` / `shiki_provider_v1_exchange` / `shiki_provider_v1_release` / `shiki_provider_v1_free` / `shiki_provider_v1_abi_version` および各ドメインのエクスポート）は一切変更しない。
   - `shiki_providers_exact.wasm`（`exact,wasm-builtins`：`BigInt`/`BigFloat`/`Rational`/`Decimal`/`Interval`）
   - `shiki_providers_pattern.wasm`（`pattern,wasm-builtins`：`std.regex`）
   - `shiki_providers_crypto.wasm`（`crypto,wasm-builtins`：`std.crypto` および `std.hash` の SHA-256/SHA-512）
   - `shiki_providers_compress.wasm`（`compress,wasm-builtins`：`std.compress`）
   - `shiki_providers_formats.wasm`（`formats`：`std.serde` の TOML/YAML、[ADR 0371](0371-wasm-static-codecs.md)）
   - `shiki_providers_unicode.wasm`（`unicode`：`std.text` の Unicode 正規化、[ADR 0385](0385-unicode-normalization.md)）
3. **保守的ドメイン判定とフォールバック契約**:
   `crates/shiki-cli/src/provider_link.rs` の `select_domain` はリンク前のゲスト Wasm モジュールのデータセクションを走査し、到達しうるドメイン文字列および `science` 経由の `"Owner.op"` 文字列から保守的な過大近似集合を求める。
   - 集合が単一の対応ドメインに一致し、かつ対応する `shiki_providers_<domain>.wasm` が存在する（開発時は `target/wasm32-wasip1/release/`、パッケージ版 CLI では `build.rs` 経由の組み込み）場合のみ、その小型リアクターを選択する。
   - 複数ドメインを併用する場合、未分割ドメイン（`calendar`, `raster`, `binary`, `science` 固有機能）を使う場合、認識不能な `science` 呼び出しがある場合、または小型リアクターが未配置の場合は、常にフル版 `shiki_providers.wasm` へ透過的にフォールバックする。
4. **CI とリリース成果物の共有**:
   `scripts/candidate.py --export-wasi-dir dist/wasi`（`ci.yml` / `release.yml` の `wasi-artifacts` ジョブ）が `shiki_providers.wasm` と 6 つのドメインリアクターおよび `shiki.wasm` を一括生成して共有する。

## 実測サイズ

### リアクター単体（`wasm32-wasip1`）

| アーティファクト | 構成 | 合計バイト数 | `code` | `data` | 削減率（基準比） |
|---|---|---:|---:|---:|---:|
| `shiki_providers.wasm`（基準） | `release` 全ドメイン | 6,970,395 | 4,819,310 | 1,283,492 | — |
| `shiki_providers.wasm`（Step 1） | `wasm-release` 全ドメイン | 4,905,707 | 3,680,765 | 1,210,196 | -29.6% |
| `shiki_providers_unicode.wasm` | `unicode` | 191,810 | 71,650 | 119,226 | -97.2% |
| `shiki_providers_compress.wasm` | `compress,wasm-builtins` | 371,178 | 303,066 | 65,563 | -94.7% |
| `shiki_providers_exact.wasm` | `exact,wasm-builtins` | 391,590 | 344,940 | 44,958 | -94.4% |
| `shiki_providers_crypto.wasm` | `crypto,wasm-builtins` | 456,529 | 380,957 | 73,446 | -93.5% |
| `shiki_providers_formats.wasm` | `formats` | 1,036,167 | 941,466 | 90,491 | -85.1% |
| `shiki_providers_pattern.wasm` | `pattern,wasm-builtins` | 1,046,528 | 669,130 | 373,147 | -85.0% |

参考として未分割ドメインの単体重量も計測した：`raster` は 527,699 B（`code` 439,222 / `data` 85,715）、`calendar` は 658,875 B（`code` 335,610 / `data` 320,643、`jiff-tzdb` 含む）。

### リンク済み WASI 出力（`wasm` / `wasip2`）

| プログラム | ターゲット | 変更前 | Step 1 のみ | Step 2（ドメイン分割） | 削減率 |
|---|---|---:|---:|---:|---:|
| `std.exact` (`BigInt` 乗算) | `wasm` | 6,186,565 | 4,907,871 | 440,687 | -92.9% |
| `std.exact` (`BigInt` 乗算) | `wasip2` | 6,192,605 | 4,913,911 | 446,066 | -92.8% |
| `std.regex` (`find_all` + `replace_all`) | `wasm` | 6,189,859 | 4,911,153 | 1,087,454 | -82.4% |
| `std.regex` (`find_all` + `replace_all`) | `wasip2` | 6,195,873 | 4,917,167 | 1,093,467 | -82.4% |
| `std.crypto` (`hmac_sha256`) | `wasm` | 6,177,896 | 4,899,232 | 491,933 | -92.0% |
| `std.crypto` (`hmac_sha256`) | `wasip2` | 6,183,896 | 4,905,232 | 497,932 | -91.9% |
| `std.compress` (`gzip`) | `wasm` | 6,184,612 | 4,905,952 | 414,408 | -93.3% |
| `std.compress` (`gzip`) | `wasip2` | 6,190,612 | 4,911,952 | 419,747 | -93.2% |
| `std.text` (`nfkc`) | `wasm` | 6,170,783 | 4,892,084 | 226,890 | -96.3% |
| `std.text` (`nfkc`) | `wasip2` | 6,176,779 | 4,898,080 | 232,225 | -96.2% |
| 複合ドメイン (`exact` + `regex`) | `wasm` | 6,196,994 | 4,918,278 | 4,918,278 | -20.6% |
| 複合ドメイン (`exact` + `regex`) | `wasip2` | 6,203,042 | 4,924,326 | 4,924,326 | -20.6% |

## 影響

- `compiler/*.shiki`、`crates/shiki-rt/`、Runtime ABI v3、Slot ABI v3、Provider ABI v1、Host ABI v2、`Cargo.lock` および Stage 0 凍結ファイル群は変更しない。
- [ADR 0373](0373-phase15-no-wasip1-fallback.md) のゼロフォールバック保証および `provider_linked` トレースイベントの形式は維持される。
