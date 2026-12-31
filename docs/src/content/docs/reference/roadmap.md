---
title: ロードマップと開発計画
description: 0.14.2 開発版までに完了したマイルストーン、v0.15.0（ADR 0464）の計画、科学計算・機械学習・標準ライブラリの今後の課題を整理します。
---

## 現在の到達点と v0.15.0 の計画

ADR 0317 で SemVer 0.x に移行し、次のマイルストーンまで完了しています。

- **`0.10.0`**: Phase 12〜16 の言語・標準ライブラリ拡張
- **`0.11.0`**: 公式インストーラー、LSP、VS Code 拡張、ワークスペースキャッシュ
- **`0.12.0`**: Native / Wasm 最適化と Runtime ABI v4
- **`0.13.0`**: WasmGC / WASI 高速化、BigInt 連携、Native 静的借用（RC 除去）、`Array[Struct]` ループ特殊化、Stage 2 Core 運用ゲート
- **`0.14.0`（完了 — Epic #818）**: 全ターゲット標準ライブラリの信頼性・実用性を完成。Wasm マトリクス必須 57/57 件合格（フォールバック 0・退行 0）、Linux x86-64 の Stage 2 / Stage 3 バイト一致セルフビルド（Core 関数数 6,678 / 7,000、16/16 適合性試験一致）、Native / Wasm 性能予算ゲートを通過しました（実測記録は [ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md) §1 を参照）。
- **`0.14.1`** で標準ライブラリ・コンパイラ・ランタイムの性能を改善し、ターゲット間の動作の差を縮小しました。
- **`0.14.2`** で JavaScript と WasmGC の科学計算・データ形式の対応を広げ、後置の `.await` とトレイトのエフェクトパラメータを追加し、起動・`shiki check`・SQLite を高速化しました。

### リリース予定: `0.14.3`

科学計算の核（[ADR 0471](https://github.com/ks250206/shiki-lang/blob/main/specification/0471-closure-lifetime-library-inlining-and-pivot-scales.md)、[ADR 0486](https://github.com/ks250206/shiki-lang/blob/main/specification/0486-native-fma-row-updates-and-scale-free-rank.md)）と、ループの中の小さな値（[ADR 0482](https://github.com/ks250206/shiki-lang/blob/main/specification/0482-prelude-inlining-carried-records-and-scalar-facts.md)）の改善が入る予定です。

- Native で、`std.numpy` の軸方向の集計と `np.map` が 16〜30 倍速くなります。
- クロージャを累計 65,536 個作ると止まる制限を、Wasm-GC、WASI、インタープリタの Core VM からなくします。
- `linalg.det` などの特異判定が、行や列の単位の違いに影響されなくなります。`Tensor` の `solve`・`inverse`・`lu` も、列（未知数）の単位の違いに影響されなくなります。
- `.abs()`、`.min(y)`、`Option` の `.map(f)` のような prelude の小さなメソッドを、Native と Wasm-GC では呼び出しなしで実行します。Native では、これらを使うループが 1.8〜39 倍速くなります。
- ループで小さな構造体やタプルを更新しても、反復ごとに割り当てなくなります。このようなループは、Native で 34〜38 倍、JavaScript で 3〜5 倍、Wasm-GC で約 1.2 倍速くなります。
- Wasm-GC と WASI で、`mut` 引数のレコードが持つ配列の更新と `a[i][j]` の更新が、書き込みのたびに配列をコピーしなくなり、ループが線形時間で終わります。整数演算、小さな関数、`Map.insert` のコードも短くなります（[ADR 0372](https://github.com/ks250206/shiki-lang/blob/main/specification/0372-wasm-gc-and-size-optimizations.md)）。
- JavaScript で、`Array`、`Map`、`Option` など型の決まった値のメソッドを直接呼び出します。
- `--target js` で、`Codec` 制約を持つメソッドを使え、別のモジュールの同名の型を区別し、ジェネリックな `pub fn` を警告付きで除きます。
- Native で、`mul_add` と、ループの中の `c[i][j] += x` が数十倍以上速くなり、`exp2` も約 3 倍速くなります。
- Native で、レコードから取り出した配列を更新するときのコピーが減ります。`--explain` は、配列の要素の共有によるコピーも報告します。
- 文字列をキーとする `Map` の更新が、Native で 4 倍、WASI と WasmGC で 4〜15 倍速くなります（[ADR 0477](https://github.com/ks250206/shiki-lang/blob/main/specification/0477-wasm-map-tree-and-hash-table.md)、[ADR 0480](https://github.com/ks250206/shiki-lang/blob/main/specification/0480-native-packed-map-rows-and-small-prelude-calls.md)）。
- WASI の `std.exact.BigInt` が、和差と 1 語の積商を provider なしで計算します（[ADR 0479](https://github.com/ks250206/shiki-lang/blob/main/specification/0479-wasi-bigint-guest-words.md)）。

### 次のマイルストーン: `0.15.0`（[ADR 0464](https://github.com/ks250206/shiki-lang/blob/main/specification/0464-v015-js-core-unification-and-core-budget.md)）

1. **Stage 2 Core 関数予算の削減（`< 6,200`）**: JS 統合の前提条件として、現在の 6,678 関数から正味 479 関数以上削減し、`< 6,200`（上限 8,192 は維持）を達成します。単相化前の単純な長さ・バリアント判定の直接変換、空 Map 構築と `map_put` / `map_get` の融合、深さ検査・木メタデータ射影の共通化、`native_formats` / `codec` / `wasmgc` の共通化を段階的に検証します。
2. **JavaScript バックエンドの Core IR 一本化と `lower.rs` の廃止**: Stage 2 Core 予算 `< 6,200` を満たした後、コマンド・ES Modules・TypeScript パッケージ・ベンチマークの JS コード生成を単一の検証済み Core IR 経路へ統合します。同期側の `EnumSet`・コーデック・ホストサービス差分を埋め、非同期中断・ハンドラー・`Task.select`・型付き CLI を Core 経由へ移行したうえで、JS 向け `--pipeline legacy` と旧 AST 変換器 `lower.rs` を廃止します。
3. **v0.14.0 レビューで整理した非ブロッキング改善**（ADR 0464 §4）: ジェネレーター融合コピー上限の調整と、`Repr::EnumTag` のコンパクト表現拡張が残っています。その他の項目は対応済みです。

[対応表](../status/) には各項目の範囲、検査コード、今後の設計候補を掲載しています。[Notebook](../../guide/notebook/) でセルごとの再計算も試せます。

## 実装済みの主な領域

| 分野 | 試せること |
| --- | --- |
| 言語基盤・型システム | [固定幅整数・狭幅浮動小数点](../../guide/values/)、[型別名・関連型・定数ジェネリクス](../../guide/type-system/)、[トレイト・ブランケット実装・`@derive`](../../next/traits/)、[ジェネレーター・`yield`・`defer`](../../guide/generator/)、[コンパイル時評価と型付きマクロ](../../guide/comptime/)、[多相エフェクトとハンドラー](../../guide/effects/)・[独自エフェクトとホスト差し替え](../../guide/host-effects/) |
| 静的検証・証明 | [契約と代数データ型の検証](../../guide/proof/)、[等式証明カーネルと有限状態機械](../../guide/kernel/)、[`strict` と証明書](../../guide/strict/)、[証明項の独立検査と Lean 4 出力](../../guide/proof-terms/) |
| 並行・ネットワーク・入出力 | [タスクグループと非同期処理](../../guide/async/)、[チャネル・Mutex・Semaphore・Atomic・Once](../../guide/concurrency/)、[Send / Sync 型検査](../../guide/transfer/)、[HTTP サーバー・TLS・HTTP/2](../../guide/http-server/)、[WebSocket](../../guide/websocket/)、[SQLite とトランザクション](../../guide/database/)、[HTTP/3 試作](../../guide/http3/)・[WebRTC 試作](../../guide/webrtc/) |
| 連携・配布・開発支援 | [JavaScript / TypeScript / npm](../../guide/javascript/)、[WIT・コンポーネント・ブラウザ・Python・Rust・DLPack](../../guide/interop/)、[C# / .NET 8](../../guide/csharp/)、[管理ヒープと弱参照](../../guide/gc/)、[署名付き配布とロック](../../guide/distribution/)、[プロファイルと割り当て計測](../../guide/profile/)、[CLI 開発ツール](../../guide/development/)・[LSP](../../guide/lsp/)・[型付き Hole と AI 支援](../../guide/assist/) |
| 標準・科学計算・ML | [バイト列・正規表現・UUID・ハッシュ・高精度演算](../../guide/standard/)・[乱数と暗号](../../guide/crypto/)・[BigFloat](../../guide/bigfloat/)、[Tensor・物理単位](../../guide/science/)、[線形代数](../../guide/linear/)、[FFT](../../guide/fft/)、[自動微分・2 階微分・HVP](../../guide/autodiff/)、[DataFrame・Arrow・Parquet・時系列・HDF5](../../guide/data-science/)・[時系列校正](../../guide/timeseries/)、[回帰・多クラス分類](../../guide/classification/)、[ニューラルネット](../../guide/neural/)、[ローカル AI](../../guide/ai-services/)・[INT8 量子化・GPU 推論](../../guide/gpu-inference/) |

以下の未実装の項目は今後の開発候補です。例に挙げるライブラリは設計上の参考であり、リリース時期や API 名は未確定です。

## 6 点の測定からの学習と次の目標

[抵抗を推定する測定例](../../guide/linear/) には、すでに最小二乗法で求めた答えがあります。これを、学習が正しく進むか確かめるためにも使えます。初期状態の 6 点に直線を当てはめると、抵抗は **50 Ω**、切片は **0.100 V** です。

1. **逆モード自動微分（実装済み）**。平均二乗誤差から傾きと切片の勾配を求め、最小二乗法の解と照合しました。共有した値の勾配を加算し、微分不能な点と意図的に勾配を止める操作を区別します。
2. **テンソルと学習ループ（実装済み）**。[行列積・バイアス加算・平均](../../guide/tensor-grad/) に微分を広げました。上の直線の学習では、電流の尺度をそろえ、各反復で勾配を初期化し、元の単位に戻した推定値を最小二乗解と照合します。初期値は固定です。
3. **ニューラルネットワーク（初版実装済み）**。PyTorch、Burn、Candle を参考に、全結合、活性化、二乗誤差、SGD と Adam、学習と推論の切り替えを実装しました。シード 42 の XOR 例で重みの保存前後の予測が一致します。
4. **実行環境の拡張（初版実装済み）**。F32 と対応機器の F64 で行列積と勾配を GPU でも実行し、CPU と照合しました。外部の重みを使う場合は、型・形状・格納範囲を読み込み時に検査します。

## 科学計算・機械学習・画像

| 分野 | 現在の土台 | 次に確かめたいこと |
| --- | --- | --- |
| SciPy に相当する数値計算 | 密行列、FFT、[インピーダンス解析](../../guide/eis/)、[自然 3 次スプライン（`spline`）・Simpson 積分・適応型 Gauss–Kronrod 積分・黄金分割探索・RK4・適応刻みベクトル RK45（連続出力・イベント検出：`rk45_solve` / `rk45_path`）・硬い ODE（Rosenbrock）・シンプレクティック積分（速度 Verlet・leapfrog：`verlet` / `leapfrog`）・CSR 行列積](../../guide/numerics/) | 自動微分による多変数最小化、高次硬い ODE・イベント付き DAE への拡張 |
| scikit-learn に相当する機械学習 | [分割・標準化・線形回帰とロジスティック回帰・分類指標・交差検証](../../guide/classification/) | 重回帰の QR 解法と交差検証、多クラス分類の層化交差検証、勾配に基づく早期終了に対応 |
| 画像処理 | [PNG・JPEG、切り抜き、リサイズ、グレースケール、畳み込み、学習用テンソルへの変換](../../guide/images/) | 色プロファイル、大きな画像、補間法の拡張 |

## グラフをコードから描く

[測定結果をグラフにする](../../guide/plot/) では、上段に電流と電圧の散布図と推定直線、下段に残差の棒グラフを並べます。

- **静的な図**。Matplotlib の pyplot を参考に、折れ線、散布図、棒、ヒストグラム、複数の描画領域、軸と凡例を実装しました。CLI から SVG・PDF・EPS・PNG・TIFF へ保存できます。
- **対話型の図**。Plotly を参考に、Playground とオフラインの Notebook で値の確認、拡大・移動、系列の表示切り替えを共通化しました。
- **単位と副作用**。物理量から軸の単位を取得し、異なる次元の混在や座標の個数が合わない場合に診断します。図の組み立ては純粋です。ファイルの作成には書き込み権限を使います。

## 汎用ライブラリ

### Serde のような型付き変換

現在の [JSON と CSV](../../guide/data-exchange/) では、値の型から変換規則を決めます。`Json.encode` と `Json.decode` は構造体、列挙型、配列、タプルなどを扱えます。`Csv` は平坦な構造体の配列に対応します。未知のフィールドや型の不一致はエラーになります。

[TOML・YAML と型付き変換](../../guide/formats/) では、共通の変換関数と中間型を使い、フィールド名、既定値、独自の変換を定義できます。既存の JSON と CSV の規則は維持しています。

### 日付・時刻・経過時間

[日時と夏時間](../../guide/daylight/) では暦日、UTC の時点、経過時間、単調時計を区別します。RFC 3339 のミリ秒精度の読み書き、うるう日、IANA タイムゾーン変換を検査し、重複する時刻と存在しない時刻を別の列挙子で返します。

### 国際化（i18n）

[日英の測定レポート](../../guide/localization/) でロケール、翻訳検索、代替言語、複数形、数値・単位・通貨・日時を扱います。表示を切り替えても保存した JSON は変わりません。CLDR 46 から生成した 13 言語・15 通貨の表で、整数の複数形 6 区分と 12・24 時間表示を選びます。
