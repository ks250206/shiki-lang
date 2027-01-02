# ADR 0487 — Native LLVM バックエンド（テキスト `.ll` + ThinLTO）の完全対応と正式化

- **状態** 提案（Draft）
- **日付** 2027-01-02
- **リリース予定** v0.15.5 / v0.16.0（v0.15.4 実験的 MVP [#1279](https://github.com/ks250206/shiki-lang/issues/1279) の完全対応・正式化）
- **関連** [#1276](https://github.com/ks250206/shiki-lang/issues/1276)（C ランタイム `runtime.o` / `runtime.bc` 分割キャッシュ）、[#1277](https://github.com/ks250206/shiki-lang/issues/1277)（v0.15.4 Epic）、[#1279](https://github.com/ks250206/shiki-lang/issues/1279)（実験的 `--backend llvm` MVP）、[ADR 0348](0348-liveness-and-ownership.md)、[ADR 0444](0444-static-borrow-rc-elimination-and-map-views.md)、[ADR 0486](0486-native-fma-row-updates-and-scale-free-rank.md)

## 背景

`v0.15.4` では、[#1276](https://github.com/ks250206/shiki-lang/issues/1276) による C ランタイムの分割キャッシュ（`runtime.o` / `runtime.bc`）を土台に、実験的フラグ `shiki build --target native --backend llvm`（[#1279](https://github.com/ks250206/shiki-lang/issues/1279)）をコア計算サブセット向けに導入する。

テキスト LLVM IR（`.ll`）を出力して外部 `clang -O3 -flto=thin` で `runtime.bc` と結合する方式（LLVM ライブラリ直リンクなし）は、`shiki` バイナリの配布サイズ増加や `llvm-sys` 依存の CI 保守負担をゼロに保ったまま、以下の性能上限を解放できる。

1. **自動ベクトル化（AVX2 / NEON）・FMA・ループアンロール・大域レジスタ割当**: 数値計算（`SciMark`、`NeuralNet`、`Mandelbrot`、`NBody` 等）での大幅な伸長。
2. **ユーザーコード ⇄ `runtime.c` を跨ぐ ThinLTO インライン展開**: Cranelift では越えられなかった `program.o` ↔ `runtime.o` 境界の RC 増減・配列・`Map`・文字列ホットパスのインライン化。
3. **`native_abi` 所有権情報の直接伝達**: `noalias` / `readonly` / `inbounds` / `nsw` / `musttail` を `.ll` に明示し、Rust 級のエイリアス解析・最適化を引き出す。

本 ADR は、[#1279](https://github.com/ks250206/shiki-lang/issues/1279) の実験的 MVP を Shiki 全機能・全主要 OS で動作する**正式なリリース向け Native バックエンド**へ昇格（graduation）させるための完全対応仕様と完了基準を定める。

## 決定

言語の構文、Core IR の意味論、Runtime ABI、Host ABI、Provider ABI、および Cranelift によるデフォルト開発ビルドの挙動は変更しない。

### 1. バックエンド役割分担と CLI 仕様の正式化

- **開発ビルド（デフォルト）**: `shiki build --target native` は引き続き **Cranelift** ＋ キャッシュ済み `runtime.o`（[#1276](https://github.com/ks250206/shiki-lang/issues/1276)）を使い、サブ秒〜2 秒台の高速リビルドを維持する。
- **明示指定**: `--backend cranelift | llvm` を正式オプションへ昇格し、実験的警告を削除する。
- **リリースプロファイル連携**: `--release`（または最適化プロファイル指定時）で外部 `clang` が利用可能かつ対象ターゲットがサポート済みの場合、`--backend llvm`（`clang -O3 -flto=thin`）を既定選択する。`clang` 不在環境では明示的な診断を出して Cranelift へフォールバックするか、`--backend llvm` 明示指定時はエラーとする。

### 2. 全言語機能・サブシステムの完全パリティ

`v0.15.4` MVP（[#1279](https://github.com/ks250206/shiki-lang/issues/1279)）で対象外とした以下の領域をすべて `.ll` 出力へ完全対応させる。未対応命令による暗黙フォールバックを撤廃し、Cranelift バックエンドと 100% 同一の実行結果・エラーコード・ビット列を保証する。

| サブシステム | 現行 Cranelift 実装 | LLVM バックエンド正式対応要件 |
| :--- | :--- | :--- |
| **SIMD 組み込み** | `native_codegen/emit/simd.rs` | LLVM ベクトル型（`<4 x f64>`, `<16 x i8>` 等）・`shufflevector`・`llvm.fma.*`・ターゲット非依存組み込みへ直接写像し、x86-64 (SSE4.2/AVX2) と AArch64 (NEON) でビット一致を保証する |
| **自動微分 (Reverse AD / HVP)** | `native_codegen/ad.rs` | AD テープ記録・随伴パス・`value_and_grad` / `hvp` の呼び出し規約と [ADR 0486](0486-native-fma-row-updates-and-scale-free-rank.md) の「微分中は FMA 置換を抑止する」規則を厳守する |
| **非同期・並行・効果ハンドラ** | `native_codegen/emit/slots.rs`, `net.rs` | `async fn` ステートマシン、`Task.all`（atomic RC 切替含む）、`defer`、全ホストプロバイダ（`Sql` / `Http` / `Fs` / `Clock` / `Regex` / `Json`）と `host_providers.a` の ThinLTO／非 LTO リンク両立 |
| **Columnar / DataFrame・Text・Sequence** | `columnar.rs`, `text.rs`, `sequence.rs` | `std.data`・文字列検索・ソート等のホットヘルパーを `runtime.bc` 側で `inlinehint` 化し、ThinLTO によるインライン最適化と厳密な境界チェック (`SHK-R007`) を両立する |
| **例外・トラップ・スタック保護** | `native_codegen/mod.rs` | 0 除算・境界外アクセス・契約違反・スタックヘッドルーム（[ADR 0159](0159-stack-headroom-for-values.md)）の終了コードと診断メッセージを Cranelift と完全一致させる |
| **GPU / FFI 相互運用** | `gpu.rs`, FFI ABI | C ABI 構造体渡し・コールバック・境界付きテンソルバッファ相互運用を LLVM `ccc` / プラットフォーム ABI に準拠させる |

### 3. 決定論性・IEEE 754 準拠・`native_abi` メタデータ規約

- **厳密な浮動小数点セマンティクス**: `-ffast-math` / `fast` フラグはデフォルトで**禁止**とする。[ADR 0135](0135-shared-transcendental-functions.md) の超越関数ビット一致および [ADR 0486](0486-native-fma-row-updates-and-scale-free-rank.md) の FMA 丸め規則を守り、Cranelift・Interpreter・Wasm とのビット差を生まないこと。
- **所有権・借用メタデータの健全性**: `native_abi` が証明した一意所有・不変借用領域にのみ `noalias` / `readonly` / `dereferenceable` を付与し、`native_abi/verify.rs` の不変条件と照合する。末尾再帰最適化済み呼び出しには `musttail`（または安全な `tail`）を適用し、スタック消費量のリグレッションを防ぐ。
- **ビルド再現性**: 出力 `.ll` とキャッシュキー（Shiki バージョン＋ターゲットトリプル＋`clang` バージョン＋ABI ハッシュ）を決定論的に生成し、クリーンビルドとキャッシュビルドで同一出力を得る。

### 4. マルチプラットフォーム・CI 正式サポート

- **対応ターゲット**:
  - `x86_64-unknown-linux-gnu`（`clang` + `lld` 優先 / GNU `ld` フォールバック）
  - `aarch64-unknown-linux-gnu`
  - `aarch64-apple-darwin`（Apple Clang / Xcode ツールチェーン）
  - `x86_64-pc-windows-msvc`（`clang-cl` / LLVM-MinGW 検討・サポート条件を明記）
- **CI マトリクス**: 既存の `tests/native-std/`・コアテスト・LangArena 検証スモーク（`test.js`）・`benchmarks-shiki` 実用スイート（`realworld/`）を `--backend llvm` でも継続実行し、Cranelift との出力完全一致をゲート化する。

## 完了基準（Graduation Checklist）

以下すべてを満たした時点で `--backend llvm` を実験的ステータスから正式機能へ昇格する。

- [ ] **機能パリティ 100%**: `tests/native-std/` および全 Native AOT テストが `--backend llvm` で全件パスし、Cranelift と stdout / stderr / 終了コードが一致する
- [ ] **SIMD / AD / Async / DB**: `scimark`・`adbench`・`techempower`・`realworld/01–04`・`LangArena 50` 全 50 タスクがチェックサム完全一致で完走する
- [ ] **安全性・メモリ健全性**: ASan / UBSan およびマルチスレッド `Task.all` ストレステストでリーク・データ競合・未定義動作がゼロである
- [ ] **性能検証**:
  - `SciMark 2.0` が Cranelift 比 **1.5× 以上**（750–1,000+ MFLOPS）
  - `LangArena 50` 合計時間が Cranelift 比 **15〜30% 以上短縮**（Score 62–70 圏内を目標）
  - `realworld/01–04` で Cranelift 比リグレッションゼロ、かつ `1A` Rust 同等・`03` RC 処理 +25% 以上
- [ ] **クロスプラットフォーム CI**: Linux (x86_64 / aarch64)・macOS (arm64)・Windows の各 CI ジョブがグリーンで安定稼働する
- [ ] **ドキュメント・運用**: `--backend` / `--release` の挙動、`clang` 要件、キャッシュ管理（`SHIKI_CACHE_DIR` 等）を公式ドキュメントと CLI ヘルプへ反映する

## トレードオフとリスク

- **ビルド時間**: ThinLTO を有効にした `--backend llvm` は Cranelift よりコンパイル時間が長い。普段の開発ループは Cranelift（[#1276](https://github.com/ks250206/shiki-lang/issues/1276) のキャッシュで 1〜2 秒）、リリース・ベンチマーク時は `--backend llvm` と役割を明確に分けることで DX 悪化を避ける。
- **`clang` バージョン差**: ユーザー環境の `clang` バージョンごとに LLVM IR テキスト構文（opaque pointers は LLVM 17+ で統一済み）や属性の互換性差が生じうる。最小サポートバージョン（例: Clang 17+）を明示し、`clang --version` 検査と `runtime.bc` キャッシュキーへの組み込みで不整合を防ぐ。
- **二系統バックエンドの保守コスト**: Cranelift と LLVM の 2 バックエンドを維持する負担を抑えるため、最適化・所有権解析・ABI 設計はすべて上流の `ir/opt/` と `native_abi/` に集約し、両バックエンドは「薄い lowering 層」に徹する。
