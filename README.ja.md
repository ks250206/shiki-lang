# Shiki（式）

[English](README.md) · **日本語**

[公式ガイド](https://ks250206.github.io/shiki-lang/) · [なぜ Shiki？](https://ks250206.github.io/shiki-lang/guide/why/) · [Playground](https://ks250206.github.io/shiki-lang/playground/) · [Notebook](https://ks250206.github.io/shiki-lang/playground/?example=notebook) · [VS Code 拡張](https://ks250206.github.io/shiki-lang/guide/tools/)

Shiki は科学・工学・検証可能な計算のための、静的型付きで式を中心とする実験的な汎用言語です。MoonBit、Lean 4、Dafny や科学技術計算向け言語を参考にしています。

## まず動かす

[0.10.0 のダウンロードと SHA-256・来歴証明の確認](https://ks250206.github.io/shiki-lang/guide/rc/)、またはタグ付きリリースの [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) から Linux x86-64・arm64（glibc 2.39 以降、Linux arm64 はタグ付き GitHub Releases で配布）、Apple Silicon 搭載の macOS、Windows x64 向けの Stage 2 組み込み済み CLI とサンプルを入手できます。[配布物の検査](specification/0014-release-candidate.md)と[セキュリティ方針](SECURITY.md)も参照してください。

配布 ZIP と依存パッケージを手元に用意すれば、インターネット接続も Rust ツールチェーン（`rustc`、`cargo`、`rustup`）も不要です。Native・JIT（実行のみ）・WASI・WasmGC・JS をオフラインでビルド・実行できます。Native と WASI では拡張標準ライブラリと型付き Serde も利用できます。 Native のリンクには C ツールチェーンと OS の SDK、`shiki run --target wasm` には Wasmtime 51、JS と WasmGC の実行には Node.js 24 以上を用意してください。

~~~shiki
fn main() effects { Console } {
  println("Hello, Shiki!")
}
~~~

公式インストーラーを使うと、`sudo` や管理者権限なしでユーザーローカルに Stage 2 組み込み済み CLI を導入できます（Linux x86-64 / arm64・macOS Apple Silicon・Windows x64 対応。Linux arm64 はタグ付き GitHub Releases 経由で配布されます。展開前に `SHA256SUMS.txt` で SHA-256 とアーカイブ内容を検証し、一時ディレクトリからアトミックに入れ替えます。既定の導入先は Linux/macOS が `~/.local/share/shiki`、Windows が `%LOCALAPPDATA%\Shiki\toolchain` です）。

~~~sh
# Linux (x86-64 / arm64) / macOS (Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh

# 公開済みリリースタグ（vX.Y.Z を置換）の固定 + GitHub Artifact Attestation 検証（`gh` が必要）
curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh -s -- --version vX.Y.Z --verify-attestation
~~~

> **Homebrew（tap 初期セットアップ準備中）:** メンテナーが `ks250206/homebrew-tap` リポジトリとシークレットを用意し最初のタグ付きリリースを公開すると、macOS（Apple Silicon）および Linux（x86-64 / arm64）で `brew install ks250206/tap/shiki` が利用可能になります。それまでは上記の `install.sh` または [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) を使用してください。

~~~powershell
# Windows (x64, PowerShell)
irm https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.ps1 | iex
~~~

GitHub Actions（Linux・macOS・Windows）では公式の `setup-shiki` コンポジットアクションを利用できます（アクション参照と導入する CLI の `version` はそれぞれ指定でき、`vX.Y.Z` を公開済みリリースタグに置換するか、`@main` と `version: latest` を使います）。

~~~yaml
- uses: ks250206/shiki-lang/.github/actions/setup-shiki@vX.Y.Z
  with:
    version: vX.Y.Z
    verify-attestation: 'true'
~~~

導入後は、同梱サンプルをインストール先（既定: `~/.local/share/shiki`、Windows は `%LOCALAPPDATA%\Shiki\toolchain`、`SHIKI_INSTALL_DIR` で変更可）から直接実行できます。

~~~sh
shiki --version --verbose
shiki doctor
shiki run ~/.local/share/shiki/examples/hello.shiki
shiki run ~/.local/share/shiki/examples/factorial.shiki
shiki test ~/.local/share/shiki/examples/factorial.shiki
~~~

最初の例は `Hello, Shiki!`、次の例は `3628800` を表示します。最後の行は独立した `@test` 関数を実行します。

### ソースからビルドする（開発者向け・Stage 0）

> **注意:** `SHIKI_STAGE2_DIR` を指定せずに `cargo run` や `cargo install --locked --path crates/shiki-cli` でビルドしたバイナリは、Stage 2 コンパイラを埋め込まない **Stage 0 ビルド** であり、公式配布 CLI とは構成が異なります（`shiki doctor` が警告を表示します）。通常利用では [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) の配布アーカイブを使用してください。

コンパイラ開発やソースからの検証では、安定版 Rust、Cargo、C ツールチェーンを用意してリポジトリのルートで次を実行します。

~~~sh
cargo run --locked -- run examples/hello.shiki
cargo run --locked -- run examples/factorial.shiki
cargo run --locked -- test examples/factorial.shiki
# 開発者向け（Stage 0 のみ、Stage 2 未埋め込み）:
cargo install --locked --path crates/shiki-cli
~~~

ブラウザでも [電圧と電流から電力を求める](https://ks250206.github.io/shiki-lang/playground/?example=power)、[U8 と BF16 の精度を試す](https://ks250206.github.io/shiki-lang/playground/?example=precision)、[循環するグラフをたどる](https://ks250206.github.io/shiki-lang/playground/?example=cycles) の各例を実行できます。

## 言語の設計

[言語仕様書](SPECIFICATION.md) に沿い、型・証明・AI 連携・科学計算・Wasm の5分野を重視します。既定で値を不変にし、型と次元を検査し、入出力などの副作用を宣言します。[Edition 2026](specification/edition-2026.md) は移植可能なコアを定めます。[互換性の方針](specification/0013-compatibility.md)と[検証結果](https://ks250206.github.io/shiki-lang/reference/compatibility/)を公開しています。

## AI と科学計算

[ロードマップ](https://ks250206.github.io/shiki-lang/reference/roadmap/)に実装範囲と課題をまとめています。表のファイルは `shiki run` に渡せます。

| ガイド | 実行例 |
| --- | --- |
| [逆モードで勾配を計算する](https://ks250206.github.io/shiki-lang/guide/autodiff/) | `examples/autodiff/main.shiki` |
| [行列積を微分する](https://ks250206.github.io/shiki-lang/guide/tensor-grad/) | `examples/tensor_grad.shiki` |
| [2層ネットワークを学習して再読込する](https://ks250206.github.io/shiki-lang/guide/neural/) | `examples/neural/main.shiki` |
| [数値積分と常微分方程式](https://ks250206.github.io/shiki-lang/guide/numerics/) | `examples/numerics.shiki` |
| [回帰と交差検証](https://ks250206.github.io/shiki-lang/guide/classification/) | `examples/classification.shiki` |
| [2階微分とヘッセ行列ベクトル積](https://ks250206.github.io/shiki-lang/guide/autodiff/) | `examples/curvature.shiki` |
| [重回帰と多クラス分類](https://ks250206.github.io/shiki-lang/guide/classification/) | `examples/multivariate.shiki` |
| [画像・暦・形式変換の単体ビルド](https://ks250206.github.io/shiki-lang/guide/build/) | `examples/portable.shiki` |
| [型付きTOML・YAML変換](https://ks250206.github.io/shiki-lang/guide/formats/) | `examples/formats.shiki` |
| [夏時間の重複を扱う](https://ks250206.github.io/shiki-lang/guide/daylight/) | `examples/daylight.shiki` |
| [測定レポートの国際化](https://ks250206.github.io/shiki-lang/guide/localization/) | `examples/localization.shiki` |
| [画像の読み込み・加工・正規化](https://ks250206.github.io/shiki-lang/guide/images/) | `examples/images.shiki` |
| [測定値と残差を描く](https://ks250206.github.io/shiki-lang/guide/plot/) | `examples/plot/main.shiki` |

ニューラルネットワークの例では Adam で XOR を学習します。`std.learn` は k-means、DBSCAN、主成分分析、決定木、ランダムフォレスト、勾配ブースティング、k 近傍法と分類の評価指標を提供し、シードを固定すれば全環境でビット単位に一致します。`nn.train_regression` は平均二乗誤差で連続値を回帰します。グラフの例は SVG、Playground、オフラインのノートブックで図の定義を共有します。`shiki notebook examples/plot/notebook.shiki --html > histogram.html` で操作できるヒストグラムを保存できます。

標準モジュールの公開 API は [標準ライブラリリファレンス](https://ks250206.github.io/shiki-lang/reference/std/) と [ADR 0067（標準 API の設計規約案）](specification/0067-stdlib-api.md) を参照してください。ADR 0067 に沿い、値の構築・復元はモジュール関数、値に固有の操作は `impl` メソッド（例: `d.add_months(1)?`、`img.to_gray()?.resize(4, 2)?`、`df.group_by("k")?.mean("v")?`、`req.with_header(...)`）、複数設定を受け取る関数では名前付きフィールドのオプション構造体（`CropRect`、`PeakOptions`、`SolveOptions`、`OdeOptions`、`CorsOptions` など）を推奨の入口としつつ、既存のモジュール関数も後方互換として維持しています。

[単位とテンソル](https://ks250206.github.io/shiki-lang/guide/science/) · [インピーダンス解析](https://ks250206.github.io/shiki-lang/guide/eis/) · [FFT](https://ks250206.github.io/shiki-lang/guide/fft/) · [最小二乗法](https://ks250206.github.io/shiki-lang/guide/linear/) · [型状態](https://ks250206.github.io/shiki-lang/guide/typestate/) · [CSVとJSON](https://ks250206.github.io/shiki-lang/guide/data-exchange/)

## 他言語から呼び出す

[JavaScript と TypeScript](https://ks250206.github.io/shiki-lang/guide/javascript/) では、公開関数から ES Modules、ソースマップ、型宣言を生成できます。[Wasm・Python・Rust](https://ks250206.github.io/shiki-lang/guide/interop/) ではコンポーネントやブラウザ用ライブラリ、CPU テンソルを交換するバインディングを作れます。

~~~sh
shiki build examples/javascript/readings.shiki --target js --bindings typescript -o readings
shiki build examples/interop/reading.shiki --target wit -o reading.wit
~~~

## 対応状況

各項目の対象は [Edition 2026](specification/edition-2026.md) と[個別の設計記録](specification/)で定めます。[公式ガイドの対応表](https://ks250206.github.io/shiki-lang/reference/status/)にも同じ内容を掲載します。機能名から検査コードや計画の根拠を開けます。

- `planned` は仕様書にある計画や設計候補です。現行版では利用できません。
- `experimental` は試験実装です。API と挙動は変更されることがあります。
- `partial` は要件の一部を満たし、未達の条件を表に記載した機能です。
- `supported` は表に記載した範囲で仕様が定まり、正常系と境界値または異常系を試験し、対象環境の CI に合格した機能です。安定版の保証は別途扱います。
- [判定基準](specification/support.json)は実装と検査結果を合わせてレビューします。Edition 2026 は実装に参加していない AI が Linux x86-64 と WASI で [122 件の互換性試験](specification/reviews/1.44.0-dev.md)を実施しました。[試験結果の JSON](specification/reviews/1.44.0-dev.json) に対象のハッシュを記録しています。 旧版名 `1.44.0-dev` は ADR 0317 で SemVer 0.x に移行する前のレビュー記録に残しています。

<!-- capabilities:start -->
| 機能 | 状態 | 対象範囲 | 検証内容または残る課題 |
| --- | --- | --- | --- |
| [構文解析](crates/shiki-syntax/tests/parser.rs) | `supported` | 無損失CST・Unicode識別子・バイト位置・構文エラーからの復帰 | 複数のエラー後も原文と位置を保持 |
| [型](crates/shiki-interpreter/tests/precision.rs) | `supported` | 局所型推論・符号ありとなしの8〜128ビット整数・F16・BF16・F32・F64 | 整数の境界・丸め・明示的な変換を検査 |
| [Edition 2026](scripts/edition_review.py) | `supported` | 規範文法・標準API・CLI・ABI 3とv0.9／v1.0開発版からの移行 | 実装に参加していないAIがLinuxとWASIで互換性122件を検査 |
| [文字列と検査付き演算](scripts/conformance.py) | `supported` | Unicode 文字列の検索・幅揃え、文字列と数値の書式、検査付き整数演算、有限な F64 の変換、三角関数とべき乗 | Unicodeとオーバーフローの結果を独立計算と照合 |
| [式](crates/shiki-interpreter/tests/semantics.rs) | `supported` | ブロック、if let、while let、for、値を返す loop、代入、return、パイプ、再帰、Option・Result の合成 | 評価順・早期終了・トラップを検査 |
| [データ型](crates/shiki-interpreter/tests/semantics.rs) | `supported` | 構造体の既定値・フィールド代入・更新/省略構築構文（..）・列挙型・ガードと入れ子のmatch・Option・Result・? | 入れ子の照合と非網羅パターンの拒否、フィールド代入が別名に波及しないことを検査 |
| [実行時処理](crates/shiki-interpreter/src/graph.rs) | `supported` | 不変値の共有・算術検査・明示的な副作用・一時グラフ内の循環参照 | 弱参照で節点と値の解放を確認し65,536節点の環を検査 |
| [値の更新](crates/shiki-interpreter/tests/uniqueness.rs) | `supported` | 最後の使用の推論による移動で、一意な配列・Map・Set・キュー・構造体を全ターゲットで上書き更新し、build --explain がコピーと理由を報告 | 別名・クロージャー・ループ・タスクの引数の値を保ち、呼び出しとフィールドを通した10万回の更新を線形時間で行い、各コピーの理由を検査 |
| [型状態](crates/shiki-interpreter/tests/affine.rs) | `supported` | 公称型・アフィンな総称構造体と列挙型・分岐をまたぐ移動検査 | 入れ子のコンテナで二重の移動を拒否 |
| [契約](crates/shiki-interpreter/tests/generics.rs) | `supported` | 表明・事前事後条件・ループ不変条件・停止尺度・篩型・総称構造体の不変条件 | 型引数を反映した構築と不変条件の迂回拒否を検査 |
| [ヒープ割り当てのない関数](crates/shiki-interpreter/tests/no_alloc.rs) | `supported` | 関数・メソッド・トレイトのメソッドの @no_alloc。推論した呼び出し先・型の制約・トレイトオブジェクトを通して推移的に検査し、全コマンドで位置と理由を示す | 割り当てのない計算核を実行し、文字列・配列・クロージャ・列挙型の値・動的ディスパッチ・割り当てる呼び出し先を位置付きで拒否 |
| [静的検証](crates/shiki-cli/tests/proof.rs) | `supported` | Z3 で契約・相互再帰・境界・代数的データ・再帰列挙型の構造帰納法と補題・配列の構築と並べ替え・文字列・Map と Set・固定幅整数とビット演算・invariant 付きの構造体を検証し、IEEE 754 の商を安全な区間で先に検査 | ガード付き分岐、再帰、構造帰納法、反例、Unicode の文字列長、Map の長さ、シフトと桁あふれの罠、try_from の不変条件、対象外の型、時間切れを検査 |
| [開発ツール](crates/shiki-cli/tests/tooling.rs) | `supported` | CLI、型付き引数と補完、標準入力の逐次読み取り、終了コード、JSON 診断、整形、REPL、LSP と VS Code | 独立した診断をまとめて報告し、既定の動作も保持 |
| [総称関数](crates/shiki-interpreter/tests/generics.rs) | `supported` | 型引数推論・直接呼び出しの明示型引数・純粋な関数型とクロージャ | 引数の個数・スコープ・添字との区別・パイプを検査 |
| [配列](crates/shiki-interpreter/tests/semantics.rs) | `supported` | Int・F64 配列の連続格納、構造体を列ごとに持つ Soa[T] と共有時のコピー、検索、重複除去、窓、分割、キーや比較関数の安定ソート、スカラーを広げる要素ごとの演算子、固定長の Vector[T, N] と Matrix[T, M, N] | 更新前の値の保持と範囲外の拒否を検査 |
| [イテレータ](crates/shiki-interpreter/tests/iterators.rs) | `supported` | 遅延評価の zip・chain・flat_map・rev・step_by、短絡検索、数値集計、キーによる最小・最大、fold・try_fold | 短絡評価・空入力・コールバック型を検査 |
| [モジュール](crates/shiki-interpreter/tests/packages.rs) | `supported` | ローカルのドット区切りインポート・別名・公開範囲 | 読み込みと非公開項目へのアクセス拒否を検査 |
| [トレイト](crates/shiki-interpreter/tests/generics.rs) | `supported` | 構造体と列挙型のメソッド・総称実装・型引数ごとの複数制約 | 全制約の充足とメソッドの曖昧さを検査 |
| [トレイトオブジェクト](crates/shiki-interpreter/tests/dyn_trait.rs) | `supported` | Send・Sync を指定できる dyn Trait を配列・フィールド・引数・戻り値に使い、オブジェクト安全性の検査と全ターゲットでのメソッド呼び出し | 変換の場所とオブジェクト安全性、アフィン値と等価比較の拒否、4 ターゲットでの呼び出し結果の一致を検査 |
| [標準トレイト](crates/shiki-interpreter/tests/standard_traits.rs) | `supported` | Eq・Hash・Ord・Display・Default・From/TryFrom・Parse・Iterator・演算子・Error のトレイトと @derive、トレイトの既定実装、利用者の型の Map・Set のキーと並べ替えを全ターゲットで | 導出、右辺と結果の型を持つ演算子、変換、解析、独自のイテレーター、診断、標準ライブラリの実装を検査し、適合性の例を 4 ターゲットで比較 |
| [Playground](docs/scripts/runner.test.mjs) | `supported` | ブラウザでの整形・検査・実行とイベントループに制御を返す非同期タスク | ブラウザ用の実行例と診断を検査 |
| [マップと集合](crates/shiki-interpreter/tests/semantics.rs) | `supported` | キー範囲・最小と最大、順序付き Map・Set、永続的な二分ヒープ・両端キューとイテレーター変換 | キーの一意性・値の保持・不正なキーを検査 |
| [パッケージ](crates/shiki-cli/tests/distribution.rs) | `supported` | ローカル依存・署名付きHTTPS配布物の取り込み・版管理・固定・オフライン・SBOM | 配布元・公開鍵・内容・同一版の上書き拒否・オフライン利用を検査 |
| [プロファイル](crates/shiki-cli/tests/distribution.rs) | `supported` | インタプリタの時間・回数・段階別と関数別のRustヒープ割り当て回数と要求バイト数 | 負荷による割り当ての増加と異常終了時の動作を検査 |
| [総称データ型](crates/shiki-interpreter/tests/generics.rs) | `supported` | 総称構造体と列挙型への一様なimpl・タプル・分解束縛 | 総称レシーバの検査と不正な特殊化の拒否 |
| [コード生成](crates/shiki-cli/tests/backends.rs) | `supported` | ネイティブ、WASI Preview 1 モジュール、WASI 0.2 コマンドコンポーネント（--target wasip2）、ABI 3、SHA-256 記録 | 純粋なモジュールを3環境で照合 |
| [データ交換](crates/shiki-interpreter/tests/codecs.rs) | `supported` | JSON・TOML・YAML・CSV 共通の `@serde(...)` 属性（改名・既定値・省略・平坦化・カスタム変換・列挙型タグ表現・物理量単位）、CSV 方言とファイル逐次読み込み（`std.csv`）、JSON 固有の上書きと未知キー読み飛ばし | JSON・TOML・YAML・CSV の往復変換、不正入力の拒否、ターゲット間のレコード一致を検査 |
| [科学計算](crates/shiki-interpreter/tests/precision.rs) | `supported` | SI・組立単位、接頭辞と温度の換算、物理定数、複素数、形状検査付き CPU テンソル | 16ビット両形式の有限値と丸め境界を検査 |
| [自動微分](crates/shiki-interpreter/tests/autodiff.rs) | `supported` | 純粋なスカラー損失の逆伝播、入れ子の二階微分、ヘッセ行列とベクトルの積 | 混合偏微分と方向微分を検査 |
| [可視化](docs/scripts/plot.test.mjs) | `supported` | 物理寸法、複数パネル、誤差棒・帯・等高線とヒートマップ、SVG・PDF・EPS・PNG・TIFF 出力 | Chromiumで拡大・移動・リセットと2段のPNG出力を検査 |
| [画像処理](crates/shiki-cli/tests/backends.rs) | `supported` | RGB と単一チャネルの濃淡画像、データ拡張、NCHW・NHWC、CNN 学習、Safetensors と逐次 ONNX 推論 | PNG往復・JPEG寸法・不正入力を3環境で照合 |
| [データ形式と日時](crates/shiki-cli/tests/backends.rs) | `supported` | 型付き TOML・YAML、ミリ秒 3 桁にも対応した RFC 3339、IANA 地域の暦日計算と CLDR の 13 言語 | 変換・暦・タイムゾーンを3環境で照合 |
| [科学計算モジュール](crates/shiki-interpreter/tests/stdlib.rs) | `supported` | RK45、積分、スプライン、制約なし・制約付き最適化（L-BFGS-B・拡張ラグランジュ法）、範囲・共分散付き曲線当てはめ、QR と勾配法による回帰、元の単位の係数、評価指標、モデル保存と AdamW | 未学習の点の予測・ラベル・確率の和を検査 |
| [線形代数](crates/shiki-interpreter/tests/linear.rs) | `supported` | 密行列・動的形状の QR、LU・コレスキー・対称/非対称固有値・SVD・擬似逆行列・ランク・条件数、帯行列・疎行列の反復法と fill-in 削減付き疎直接 Cholesky/LU、偏微分方程式の離散化と時間発展 | 残差・ランク不足・形状エラーを検査 |
| [信号処理](crates/shiki-interpreter/tests/fft.rs) | `supported` | 単位を保つ長さ 1〜65,536 の FFT と逆変換、実数の片側変換と 4 種類の窓関数 | 直接DFTとの照合と不正な長さの拒否を検査 |
| [インピーダンス解析](crates/shiki-cli/tests/eis.rs) | `supported` | std.eis の Nyquist・Bode データ、RC 推定、重み付き複素 LM 法による等価回路の推定、残差と標準誤差 | 合成スペクトルと不正入力を検査 |
| [証明カーネル](crates/shiki-cli/tests/kernel.rs) | `supported` | 自然数の等式・長さ付きベクトルと有限添字・タクティクス・公理追跡・証明項の再検査と消去 | 依存する引数の代入と不正な証明項の拒否を検査 |
| [モデル検査](crates/shiki-cli/tests/kernel.rs) | `supported` | 有限グラフの到達可能性・デッドロック・AG・AF・AGAFと反例 | 3状態の全グラフで不動点計算の結果と照合 |
| [開発支援](crates/shiki-cli/tests/assist.rs) | `supported` | 型付き穴・複数ファイルの変更案の一括検査・MCP・LSP参照検索と補完 | 古い依存先・不正な編集とリンク後の型違反を拒否 |
| [ノートブック](docs/scripts/runner.test.mjs) | `supported` | CLI・Playground のセル、依存関係とキャッシュ、グラフ、更新ごとの Console 承認 | 依存セルの再計算、結果の再利用と承認の取り消しを確認 |
| [AI連携](crates/shiki-interpreter/tests/ai.rs) | `supported` | 型付き生成、ローカル HTTP または許可した HTTPS、生成条件、対話履歴、画像入力 | 構造化応答・重複キー・型違反を検査 |
| [非同期処理](crates/shiki-interpreter/tests/async.rs) | `supported` | ネイティブのインタープリターで await、スコープ付きタスク、同時実行数を制限する Task.all、期限と協調的な中断 | 結果の順序と期限切れ・失敗時のグループ中止を検査 |
| [ホスト連携](crates/shiki-interpreter/tests/async.rs) | `supported` | ファイル変更、プロセス、通信上限、JSON-RPC、型付き SQL 引数、C 関数宣言と WIT 取り込みの権限指定 | RPC応答・SQLの列名と型・権限拒否を検査 |
| [計算カーネル](crates/shiki-cli/tests/science.rs) | `supported` | CPU・WebGPU の行列積、要素演算、活性化関数、縮約、ソフトマックスと勾配。F32 と機器依存の F64 | F64精度と未対応演算の拒否を検査 |
| [JavaScript 出力](crates/shiki-cli/tests/javascript.rs) | `supported` | ES モジュール、検査付き BigInt 演算、ジェネレーター、SI 量、テンソル、権限に従う Node.js 入出力とソースマップ | Node.js で結果・トラップ・ソース位置を照合 |
| [TypeScript 連携](crates/shiki-cli/tests/javascript.rs) | `supported` | v1.20 npm パッケージ・型宣言・同期コールバック・Promise の公開 | ローカルで導入し利用側を型検査して実行 |
| [Wasm 連携](crates/shiki-cli/tests/interop.rs) | `supported` | WIT の record・variant・タプル・入れ子のコレクションに対応し、rustc・Cargo なしでコンポーネントとブラウザ用ライブラリの Canonical ABI を直接生成 | Wasmtime と JavaScript でインポートがないこと、値の往復・トラップ・メモリの再利用を検査 |
| [型の拡張](crates/shiki-interpreter/tests/type_system.rs) | `supported` | v1.22 透過的な型別名・関連型・Nat による定数次元 | 別名の展開・関連型の解決・行列の次元不一致を検査 |
| [並行処理と同期](crates/shiki-interpreter/tests/concurrency.rs) | `supported` | Send 制約付き型付きチャネルと選択、値を保護する Mutex、セマフォ、Int・Bool・F64 のアトミック変数 | 中止時の資源解放と加算の範囲を検査 |
| [Web サーバー](crates/shiki-interpreter/tests/web.rs) | `supported` | TLS 付き HTTP/1.1・HTTP/2、接続元の許可、非同期ハンドラー、フォーム、HTML エスケープ、署名付き Cookie、静的ファイルと WebSocket | 証明書・接続先の権限・時間切れからの復帰を検査 |
| [汎用ライブラリ](crates/shiki-interpreter/tests/crypto.rs) | `supported` | 正規表現、UUID、Latin-1・Windows-1252・Shift_JIS 復号、行ストリーム、環境変数、シード付き乱数と OS 乱数、暗号 | 既知の値・入力上限・権限拒否を検査 |
| [ストリームとソケット](crates/shiki-interpreter/tests/io_streams.rs) | `supported` | ファイル・標準入出力・TCP・メモリ上のバッファに共通の組み込み Reader / Writer（効果はハンドルの型で決まる）、バッファ付きのファイル書き込み、ポリシーで範囲を限った UDP ソケット、枝刈りする {a,b} 対応の glob | 上限付きの読み取り、defer による書き出し、ファイル権限、ハンドルの効果、TCP の読み過ぎた分の共有、UDP の相手の許可と期限切れ、glob の枝刈りと照合関数との一致を検査 |
| [OS とシグナル](crates/shiki-interpreter/tests/system.rs) | `supported` | ポリシーで許可したプラットフォーム・ホスト名・PID・ディレクトリ、defer で片付く一時ファイルと一時ディレクトリ、SIGINT・SIGTERM の待機と HTTP サーバーの段階的停止 | 項目ごとの許可・root の外へ出ないこと・排他的で非公開の一時項目・終了時の削除・シグナルの保留・HTTP の処理中要求の完了を検査 |
| [ハッシュと識別子](crates/shiki-interpreter/tests/hash_ids.rs) | `supported` | 依存クレートなしの MD5・SHA-1（互換性専用）、SHA-2、SHA-3、BLAKE3、XXH64、XXH3-128、SipHash-2-4、HMAC と逐次ハッシュ、UUID v3/v4/v5、単調な ULID、偏りのない nanoid | RFC・FIPS・BLAKE3・xxHash・SipHash の公式ベクトルをインタプリタ、ネイティブ、Wasm で検査 |
| [高精度数値計算](crates/shiki-interpreter/tests/standard.rs) | `supported` | v1.26 サイズ上限付き多倍長整数・有理数・十進数・外向き丸めの F64 区間 | 負の中間値の丸め・非正規数の包含・ゼロを含む区間の除算を検査 |
| [動的形状の配列](crates/shiki-interpreter/tests/data_science.rs) | `supported` | CPU の F64 配列・ストライド付きビュー・ブロードキャスト・除算・行列積・単項演算・軸別集計 | 形状変更・負のステップ・不正な形状の組を検査 |
| [表形式のデータ](crates/shiki-cli/tests/data_science.rs) | `supported` | 欠損付き Series・安定ソート・列編集・グループ集計・内部結合と左外部結合・PyArrow IPC と Parquet | 欠損を含む Arrow と Parquet の実ファイルを往復 |
| [Python・Rust 連携](crates/shiki-cli/tests/interop.rs) | `supported` | Python の dataclass・タグ付き列挙型、Rust の構造体・列挙型、入れ子配列と CPU DLPack | NumPy・Rust で配置・寿命・要素型を検査 |
| [AI 推論](crates/shiki-interpreter/tests/data_science.rs) | `supported` | Safetensors、射影付き多頭注意、学習済み位置埋め込み、シード指定の温度・top-k サンプリング | 注意重み・推論結果・不正なモデルの拒否を検査 |
| [厳格な検証](crates/shiki-cli/tests/proof.rs) | `supported` | v1.31 純粋な部分言語の strict・Z3 証明書の再検査・行列の証明・IEEE 754 倍精度 | 反例・軸の置換・証明書の改変を検査 |
| [開発ツールの拡張](crates/shiki-cli/tests/development.rs) | `supported` | v1.32 lint・API 文書・計測・デバッグ・パーサー検査・診断の解説・依存更新・LSP 拡張 | CLI の出力・ステップ実行・依存の更新とエディター操作を検査 |
| [テストランナー](crates/shiki-cli/tests/test_runner.rs) | `supported` | 名前による絞り込み、失敗したテストの再実行、@describe のグループと前後処理、リテラルのパラメーター、スナップショット、非同期テストとタイムアウト、監視モード、LCOV カバレッジ、JSON・JUnit 形式の結果 | 前後処理の順序と後始末、ケースごとの失敗、スナップショットの差分と更新、再実行の記録、タイムアウトと出力形式を検査 |
| [制御構文の拡張](crates/shiki-interpreter/tests/generator.rs) | `supported` | インタプリタ・ネイティブ・WASI・JS の再開可能なジェネレーターと、インタプリタ・ネイティブ・WASI の defer | 再開、短絡、トラップ、中止時の後始末を検査 |
| [メタプログラミング](crates/shiki-interpreter/tests/comptime.rs) | `supported` | 上限付きの整数・真偽値・文字列・配列のコンパイル時計算、モジュール・パッケージから公開できる衛生的な型付きマクロ | 変数の捕捉防止、引数の評価回数、算術と展開の上限を検査 |
| [汎用の循環参照回収](crates/shiki-interpreter/tests/gc.rs) | `supported` | v1.37 ネイティブの管理ヒープ、循環参照の自動・手動回収、弱参照と FFI 固定 | 到達不能な循環、失効した参照、上限と固定バッファの寿命を検査 |
| [エフェクトハンドラー](crates/shiki-interpreter/tests/host_effects.rs) | `supported` | 多相エフェクト、Console の捕捉、独自操作の宣言と特定のホスト操作の差し替え | エフェクトの推論、入れ子のハンドラー、出力上限を検査 |
| [スレッド安全性](crates/shiki-interpreter/tests/transfer.rs) | `supported` | v1.33 Send・Sync による並行タスクの引数と結果の検査 | 非公開フィールド、入れ子のタスク、総称制約と移動を検査 |
| [証明モデルの拡張](crates/shiki-cli/tests/proof_terms.rs) | `supported` | 再帰列挙型、線形整数・真偽値と閉じた浮動小数点演算の証拠の独立検査、Lean 4 出力、記号的 IEEE 演算のソルバー検証。一般の VC は信頼の段階（Lean 検査済み、Z3 証明木の独立再検査、cvc5 も選べるソルバー信頼）と、タクティクで閉じて sorry を数える Lean 4 出力 | ソルバーなしでの反駁と Z3 証明木の再検査、改変と信頼の詐称の拒否、線形・非線形・量化子・配列・列挙型の VC の出力を Lean で型検査 |
| [多倍長浮動小数点](crates/shiki-interpreter/tests/bigfloat.rs) | `supported` | v1.39 2〜4096 ビットの二進浮動小数点、4 種類の丸めと検査付き四則演算 | MPFR の参照値と十進表現を照合し指数の限界を検査 |
| [多倍長数の演算子と数値積分](crates/shiki-interpreter/tests/exact_arithmetic.rs) | `supported` | 多倍長整数・有理数・十進数の演算子と数としての表示、溢れない剰余演算、素因数分解、篩、有限・無限区間の適応型 Gauss–Kronrod 積分 | 演算子とメソッドの一致、トラップ、サイズ上限、Python の冪剰余、63 ビットの半素数、閉じた形の積分を照合し、インタプリタ・native・WASI の出力を比較 |
| [信号と時系列](crates/shiki-cli/tests/hdf5.rs) | `supported` | 時系列、Savitzky–Golay 平滑化・微分、ピーク検出、ベースライン補正、HDF5 入出力と許可したシリアルポート | 時刻と欠測を検査し、HDF5 ファイルの往復と不正な構造の拒否を確認 |
| [データベースのトランザクション](crates/shiki-interpreter/tests/database.rs) | `supported` | 型付き SQLite トランザクション、版付きイベントの追記、スナップショット、順序付き購読、射影と文書の保存 | 確定、失敗・中止時の取り消し、引数の数と結果の型を検査 |
| [データベースドライバー](crates/shiki-interpreter/tests/postgres.rs) | `supported` | ポリシーで名前を付けた文を SQLite と PostgreSQL（v3 プロトコル、TLS、SCRAM-SHA-256、接続プール）で共通の Db API から実行し、型付きの値と行、トランザクション、メモリ内の Db.handle を提供 | ループバックの v3 サーバーで TLS、SCRAM・MD5・平文の許可、型付きの値、確定・取り消し・破棄、プールの再利用、上限と拒否を検査 |
| [AI サービスの拡張](crates/shiki-interpreter/tests/ai_services.rs) | `supported` | v1.42 許可したローカル接続先での埋め込み、再順位付け、逐次応答と型付きツール要求 | ローカルで応答の逐次受信、引数の型、許可されていない操作の拒否と中止を検査 |
| [推論の高速化](crates/shiki-interpreter/tests/gpu_inference.rs) | `supported` | WebGPU の F32 多頭注意と F32・INT8 重みによる単一ヘッド推論 | CPU と GPU のスコアと生成結果を比較し、圧縮した重みと不正な形状を検査 |
| [C# 連携](crates/shiki-cli/tests/csharp.rs) | `supported` | .NET 8 向けのレコード・列挙型・配列・Option・Result のバインディング | 生成コードを .NET 8 でコンパイル・実行し、値の受け渡しと契約違反を検査 |
| [ビットフィールドとパケット](crates/shiki-interpreter/tests/layouts.rs) | `supported` | LSB0・MSB0 のビット配置、範囲を検査する構築・書き込み・復号、エンディアン付き整数による固定長のバイト列との変換と、shiki prove でのビットの詰め込みの検証 | 重なり・幅の超過・バイト順のない配置の拒否、ビットとバイトの往復、未使用ビットと長さの誤りの拒否、4 つのバックエンドでの std.binary とのバイト単位の一致を検査 |
<!-- capabilities:end -->

## CLI とコード生成

`shiki check FILE` でインポートを含めて型検査し、`shiki run FILE` で引数なしの main を呼び出します。`shiki test FILE` はテストを実行し、最初の失敗で停止します。`shiki doctor --format json` で[対応表の元データ](capabilities.json)を読めます。[診断](specification/diagnostic.schema.json)には元の UTF-8 のバイト位置が入ります。終了コードは成功が 0、診断が 1、使い方の誤りが 2 です。

標準の実行先はインタプリタです。配布版の [単体ビルド](https://ks250206.github.io/shiki-lang/guide/build/) は Native で Cranelift と C99 コンパイラを使い、WASI Preview 1 を直接出力します。WASI の実行には Wasmtime を使います。

~~~sh
shiki run examples/hello.shiki --target wasm
shiki build examples/hello.shiki --target native -o hello
~~~

GPU 版は `cargo run --locked --features gpu -- run examples/curvature.shiki --target gpu` で試せます。F64 にはネイティブの wgpu で `SHADER_F64` に対応する機器が必要です。

## 検証とホスト連携

- [契約](https://ks250206.github.io/shiki-lang/guide/proof/)は実行時に検査します。Z3 を用意すると `shiki prove examples/verified.shiki` で整数ループの証明を試せます。[検証の前提](specification/0007-verification.md)も確認してください。
- `shiki prove examples/prove-arrays.shiki` は配列を作る・書き換えるコードを証明します。反転と、結果が整列済みで入力の並べ替え（`a.is_permutation_of(b)`）になる挿入ソートが対象です（[ADR 0083](specification/0083-prove-arrays.md)）。
- `shiki kernel examples/equality.shiki` は Z3 なしで自然数の等式を検査します。`shiki model examples/workflow.json` は有限グラフを探索します。
- [開発支援](https://ks250206.github.io/shiki-lang/guide/assist/)では型付き穴や MCP を利用できます。[非同期処理](https://ks250206.github.io/shiki-lang/guide/async/)ではホストへのアクセスに権限を明示します。
- `shiki new demo` でアプリ、`shiki new numbers --lib` でライブラリを作成できます。`demo` 内で `shiki add numbers --path ../numbers` を実行すると依存を追加できます。

## 日本語ガイド

[最初のプログラム](https://ks250206.github.io/shiki-lang/guide/start/) · [文法早見表](https://ks250206.github.io/shiki-lang/reference/syntax/) · [コマンドと診断](https://ks250206.github.io/shiki-lang/reference/cli/)

[モジュールと公開範囲](https://ks250206.github.io/shiki-lang/next/modules/) · [トレイトとメソッド](https://ks250206.github.io/shiki-lang/next/traits/) · [Map・Set と for](https://ks250206.github.io/shiki-lang/next/collections/) · [ローカルパッケージ](https://ks250206.github.io/shiki-lang/next/packages/)

[文字列と安全な整数演算](https://ks250206.github.io/shiki-lang/guide/text/) · [互換性と試験結果](https://ks250206.github.io/shiki-lang/reference/compatibility/)

[依存の固定とオフライン実行](https://ks250206.github.io/shiki-lang/guide/distribution/) · [実行時間の測定と ABI](https://ks250206.github.io/shiki-lang/guide/profile/)

[Starlight 公式ガイド](https://ks250206.github.io/shiki-lang/)では、ブラウザでコードを整形・型検査・実行できます。手元で試すなら `shiki repl`、ファイルを整形するなら `shiki fmt hello.shiki` を使います。[VS Code 拡張の設定手順](https://ks250206.github.io/shiki-lang/guide/tools/)も用意しています。

### ガイドをローカルで開く

Rust と Node.js 24、npm を用意して次のコマンドを実行します。

~~~sh
rustup target add wasm32-wasip1
cd docs
npm ci
npm run dev
~~~

起動時に表示された URL の `/playground/` を開いてください。静的サイトは `npm run build` で `docs/dist` に生成されます。ビルド後の `npm test` で WebAssembly 版、掲載した Shiki コードと実行結果は `cargo test --workspace` で検査できます。`main` の CI が通ると、GitHub Actions がガイドと VSIX を GitHub Pages の `/shiki-lang/` に公開します。

## 開発とテスト

~~~sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --release
cargo test --locked --test backends --test distribution -- --ignored
cargo test --locked --test proof -- --ignored
cargo run --locked -- fmt --check examples tests/conformance
python3 scripts/update_readme.py
~~~

対応状況を変更する際は `capabilities.json` と `specification/support.json` を更新し、日英両方の表を再生成してください。Lean を導入後に `(cd formal && lake build)` で[形式モデル](formal/Shiki.lean)と、純粋な整数・真偽値の核の [VC 健全性定理](formal/Shiki/Semantics.lean)（ADR 0095）も検査できます。Rust 実装との同値性は未証明です。

本プロジェクトは同名のシンタックスハイライターとは無関係です。[ライセンス](LICENSE)
