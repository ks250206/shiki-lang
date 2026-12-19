# ADR 0295 — Shiki で効果・トレイト・契約を検査する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#496](https://github.com/ks250206/shiki-lang/issues/496)、Epic #455 Phase 5.2。ADR 0294 の解決済み宣言と型推論を拡張する。

## 決定

通常の `check.check_package` は純粋なままにする。診断には元の UTF-8 バイト位置を使う。宣言表の列挙順に依存しないよう、曖昧性を報告する前に候補名を整列する。差分テストでは成功時の全 `def` と `type`、失敗時の最初の診断のコード・ファイル・開始位置・終了位置・メッセージを比較する。

### トレイト

`resolve.globals` は固有メソッドとトレイトごとのメソッドを別のキーで登録する。重複実装、包括実装との競合、上位トレイト、関連型、必須メソッド、引数、戻り値、宣言を超える効果を検査する。具体型では固有メソッドを優先し、トレイトを明示した呼び出しでは指定した候補に絞る。具体的な実装が決まればその宣言、既定本体を継承すればその本体の宣言に参照を結ぶ。型変数と動的ディスパッチには仮の具体実装を割り当てない。

各モジュールで宣言と import を解決し、実装を型とトレイトの完全修飾名で照合する。`tests/conformance/builtin-trait-impls.shiki` は、期待する戻り型による `Conv[T]` の選択と明示的な `Conv[String].conv(8)` を含めて一致する。

型パラメータの境界と `where` を合わせ、上位トレイトをたどる。関連型の等式、演算子の型記述子、`From` によるエラー変換、`dyn` のオブジェクト安全性を扱う。派生実装には既存の `derive.expand` を用いる。標準トレイト名と構文はリポジトリの構文解析器に従う。例えば表示には `Display` を使う。

### 効果

演算の宣言は `effect Read() -> Int`、処理は `Read.handle(body, handler)` と書く。演算名を定義に結び、呼び出しに必要なラベルを検査する。宣言の行変数に対応する各コールバックから、仮引数が処理する固定ラベルを引き、残りを呼び出し側に要求する。ハンドラ自身は外側の行で検査する。クロージャの検査後に外側の行、非同期状態、局所束縛を復元する。

`await` には非同期文脈と Async が必要である。Task の合流、異種タプル、選択、制限時間、ワーカー、型付き Channel を区別する。Clock と Random のハンドラはその効果全体を扱う。ファイル読み取りなどの個別の差し替えでは、対象の操作だけをマスクする。

### 契約

事前条件は引数のスコープ、事後条件は戻り型の `result` を追加したスコープで Bool を要求する。ループ不変条件、減少項、assert、量化変数を検査する。ghost 関数と補題の実行時利用を制限する。実行時にも評価するレコード不変条件では量化を禁止する。精緻型には `newtype Positive = Int where self > 0` を使う。

構文解析時に生成した `R@try_from` を `R.try_from` から利用する。不変条件を経由しないフィールドや列の更新は SHK-T012 とする。全フィールドがリテラル（数値の単項負号を含む）または既知の既定値なら、定数評価器と第 2 段階の純粋関数評価器で述語を調べ、偽の場合はリテラル全体または既定値を持つ型名に診断を付ける。評価できない式には実行時検査が残る。

## 外部ソルバとの境界

`check.obligations(sources)` は検査成功時だけ `Array[solver.Obligation]` を返す。`solver.encode` の出力は次の UTF-8 一行で、末尾の改行は含まない。

```text
vc1 <file> <owner> <kind> <expression> <start> <end>
```

区切りは ASCII 空白一つ。数値は十進整数。file はローダのファイル番号、owner は宣言名の開始バイト、expression は同じモジュールの評価後の式配列の添字、start と end は式の半開バイト区間である。kind は record、requires、decreases、ensures、invariant、assert のいずれか。モジュール順にレコード、関数、既定本体、実装を列挙し、本体は子の順にたどる。記述子は同一入力の式を指す。単独では論理式や証明を復元できない。

実際の VC 生成と証明判定は引き続き Rust の `crates/shiki-cli/src/prove/` が担当する。現在の Z3 経路はサブプロセス ABI を使い、C ABI は公開しない。記述子を Z3 に直接送ることはない。

- 要求は一時ファイルに UTF-8 で `(set-option :timeout <ms>)\n<script>\n` と書く。script は VC 生成器が作る SMT-LIB 2 の宣言、仮定、検証対象の否定、`(check-sat)` など。モデル取得時は値の照会を含む。
- `z3 -smt2 <path>` を起動し、標準入力と標準エラーは閉じ、標準出力を別の一時ファイルに保存する。読み取りは先頭 1 MiB まで。非ゼロ終了と `(error ` を含む応答はエラー。判定は空白を除いた sat、unsat、unknown。値は S 式として読む。
- 経過時間は義務ごとの予算を複数の照会で共有する。約 2 ms 間隔で終了・取消・期限を確認し、実行中なら kill と wait を行う。読み取り上限はディスク・メモリ上限を保証しない。OS サンドボックスは設けていない。
- 通常のソルバ信頼モードでは VC 変換器と PATH 上の Z3 を信頼する。反例探索の unsat が証明に対応し、sat は反例確認に進む。入力の充足性照会は意味が異なる。unknown、期限超過、失敗は証明にならない。証明項検査の経路は従来通り別に扱う。

## 差分と再現

差分テストのうち次の五つは、成功したプログラムに加えて拒否するプログラムも比較する。

| テスト | 主な拒否例 | 位置 |
| --- | --- | --- |
| `imported_traits_and_invariants` | SHK-T007、SHK-T012。別モジュールのトレイト、動的型、レコード | 実装メソッド名、トレイト名、リテラル全体 |
| `adversarial_traits_and_contracts` | SHK-T007、SHK-T016、SHK-E001。境界、local 引数、契約内のクロージャ | 呼び出し名、引数名、呼び出し式 |
| `trait_resolution` | SHK-T007。同じメソッドを持つ二つのトレイトを実装 | 呼び出したメソッド名 |
| `effect_rows` | SHK-E001。行変数を介して Console が必要になる | 高階関数の呼び出し名 |
| `contract_clauses` | SHK-T012。既定値、リテラル、フィールド更新、列更新 | それぞれ型名、リテラル全体、フィールド名、列名 |


ADR 0294 の基準は import のない 193 件中 73 件の一致。今回の一致数は同じ 193 件中 143 件で、残り 50 件は `crates/shiki-cli/tests/selfhost_check.rs` の `KNOWN_GAPS` に列挙する。差分の増加も、解消後の一覧の消し忘れもテスト失敗になる。コンパイラ本体は別枠で全モジュールを入口から検査する。

非同期・タスク・チャネルと契約・精緻型・証明の既知差分は解消した。複数の型引数で特殊化したトレイト、入れ子の動的型への変換、ジェネリックなコーデック、テンソルや単位と組み合わせた例などには差分が残る。旧トレイト群で残るファイルと、その最初の差分を示す。

| ファイル | 残る差分 |
| --- | --- |
| `examples/type_system.shiki` | 関連型から得たテンソルの `matmul` |
| `tests/conformance/dyn-trait.shiki` | 空配列からのメソッド連鎖で期待型を伝える処理 |
| `tests/conformance/language-fixes.shiki` | `Quantity` の構築式 |

この段階の成功だけでは Rust 版が受理することや契約の証明を保証しない。

```sh
cargo build -p shiki-cli --bin shiki
target/debug/shiki fmt --check compiler
target/debug/shiki check compiler/main.shiki
target/debug/shiki test compiler
target/debug/shiki run compiler/main.shiki --stdin -- check < examples/contracts.shiki
cargo test -p shiki-cli --test selfhost_check
SHIKI_SELFHOST_REPORT=1 cargo test -p shiki-cli --test selfhost_check repository_corpus -- --nocapture
```
