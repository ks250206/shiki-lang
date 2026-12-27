# Wasm のサイズ・起動・速度

[English](README.md) · **日本語**

Stage 2 が `wasm-gc`、`wasm`（WASI Preview 1）、`wasip2` 向けに生成する成果物を記録します。サイズ、経路、出力は、Stage 2 をビルドするすべての PR で検査します。時間は週に一度の実行で記録するだけです。対象の Issue は [#651](https://github.com/ks250206/shiki-lang/issues/651) で、[#652](https://github.com/ks250206/shiki-lang/issues/652) の最適化は [ADR 0372](../../specification/0372-wasm-gc-and-size-optimizations.md) に記載しています。

- [`budgets.json`](budgets.json)　各例と各出力先の、想定する経路、事象、セクションごとのサイズ
- [`baseline/macos-arm64.md`](baseline/macos-arm64.md)　最初の計測結果。すべての生データは [JSON](baseline/macos-arm64.json) にあります。

## 代表例

| 例 | 分野 | `wasm-gc` | `wasm` | `wasip2` |
| --- | --- | --- | --- | --- |
| `hello` | 最小のプログラム | 直接生成 | 直接生成 | 直接生成 |
| `numeric` | `F64` と検査付き `Int` のループ | 直接生成 | 直接生成 | 直接生成 |
| `strings` | 文字列の連結、分割、走査 | 直接生成 | 直接生成 | 直接生成 |
| `adt` | 再帰する列挙型とパターン照合 | 直接生成 | 直接生成 | 直接生成 |
| `tak` | 再帰呼び出し | 直接生成 | 直接生成 | 直接生成 |
| `map` | 挿入・検索・更新 | 直接生成 | 直接生成 | 直接生成 |
| `bigint` | std.exact.BigInt の積和 | 直接生成 | 直接生成 | 直接生成 |
| `db` | std.data の内部結合とグループ別の合計 | 直接生成 | 直接生成 | 直接生成 |
| `async_direct` | 中断しない `await` | 直接生成 | 直接生成 | 直接生成 |
| `async_tasks` | `Task.join`、`sleep`、`timeout`、`defer` | 直接生成 | 直接生成 | 直接生成 |
| `http` | リクエストハンドラー | 拒否 | 仕様により拒否 | 直接生成 |

「直接生成」は、Stage 2 自身がモジュールを出力したことを表します。`wasm-gc` の Node ハーネスは `async` と `clock` を許可し、計測ごとに `await host.main()` を実行します。`async_tasks` のスリープと期限はホストのタイマーを使い、出力は引数順でインタプリタと一致する必要があります。

`wasip2` の `http` は `wasi:http` のプロキシコンポーネントです。待機中に他のタスク、期限、取り消しを進める対応は [#649](https://github.com/ks250206/shiki-lang/issues/649) で行います。Preview 1 にはネットワークがなく、`wasm-gc` の JavaScript ホストにはリクエストハンドラーがありません。

未対応の状態も想定に含みます。`budgets.json` には、`core` と `auto` それぞれの終了コード、診断コード、成果物、事象を記録しています。Stage 2 とホスト側による拒否も、すべてコード、段階、理由、位置を記録します。どれかが変わった場合や対応が済んだ場合は、更新するまで検査が失敗します。

## 実行方法

Stage 2 を埋め込んだ CLI を作り、Node 24 以降と Wasmtime 51 を `PATH` に置きます。

```sh
python3 scripts/selfhost_bootstrap.py --release --keep-stage2 target/stage2
python3 scripts/candidate.py --export-wasi-dir target/wasi
cargo build --release --locked -p shiki-providers -p shiki-host-providers
SHIKI_STAGE2_DIR=$PWD/target/stage2 SHIKI_PROVIDERS_DIR=$PWD/target \
  cargo build --release --locked -p shiki-cli --bin shiki

python3 -B scripts/bench_wasm.py --check
python3 -B scripts/bench_wasm.py --json wasm.json --markdown wasm.md
```

`SHIKI_STAGE2_BIN` に単体の Stage 2 を指定しても動きます。Stage 2 のない開発ビルドは拒否します。`--case` で例を絞り、`--compare old.json` で以前の記録との差を加えます。OS、CPU、エンジンの版、設定が異なる記録は「比較できない」と表示します。OS のリリースの違い、片方にない例、サンプル数の違いは、比較の結果に書き添えます。

## 横並び計測

上記と同じ CLI に加え、Go、C コンパイラ、Linux では GNU time（`/usr/bin/time`）を使います。WASI の `bigint` には exact 専用プロバイダが必要です。Wasmtime の `-C collector=copying` と `drc` は起動時に検査し、使えない設定には理由を記録します。

```sh
python3 -B scripts/bench_wasm_cross.py --json target/cross.json --markdown target/cross.md
python3 -B scripts/bench_wasm_cross.py --case tak --case map --case bigint --case db
# benchmarks-shiki @ 5c9e6c6
python3 -B scripts/bench_wasm_cross.py --external ../benchmarks-shiki \
  --rounds 1 --warmup 1 --iterations 2 --json target/external.json
```

新しい 4 件は Go・JS の[参照実装](references/)も同じインタプリタ出力と照合します。外部ベンチは指定したリビジョンの正規化処理と期待値を使い、V8 で全呼び出しを検証します。`pidigits` は 10,000 桁で実行します（[ADR 0440](../../specification/0440-wasmgc-exact-bigint.md)）。ファイルアクセスが必要な `1brc` は除外します。

既定ではローカルのベンチを 3 ラウンド実行し、初回の後に 10 回のウォームアップと 20 回の計測を行います。外部ベンチは 1 ラウンド、ウォームアップ 1 回、計測 2 回です。起動時間・初回・定常時の中央値、ピーク RSS、モジュールとホストのサイズを分けて表示します。計測区間、実測値、GC の推奨設定は [ADR 0435](../../specification/0435-wasm-cross-target-benchmark-harness.md) を参照してください。

## 検査の内容

`--check` は、次のどれかが成り立たないと失敗します。

- `budgets.json` 自体が正しい。項目、型、範囲、経路の組み合わせ、セクションの合計を調べ、壊れていれば最初のビルドの前に失敗します。
- 各ビルドが経路の記録をちょうど一つ残す。記録は [ADR 0262](../../specification/0262-pipeline-route-accounting-and-fallback-detection.md) の規則（事象の名前、順序、出所、理由と位置、アダプターと `world`、フォールバックの許可）に従い、`core` と `auto` の両方で `budgets.json` と一致する。
- ビルドの結果が記録と一致する。成功なら終了コードは 0 で、標準エラー出力は空、ファイルは一つです。拒否なら終了コードは 1 で、診断は一つ、ファイルは残りません。異常終了は拒否とみなしません。
- Stage 2 がコンパイルし、`core` と `auto` の成果物が同じバイト列になる。違ってよいのは、同じ拒否の後に `auto` がフォールバックする場合だけです。
- 成果物が、`wasip2` ではコンポーネント、ほかの出力先ではコアモジュールである。Wasmtime はどちらも実行できるため、出力からは区別できません。
- 成果物がインタプリタの同梱ではない。記録ではなくファイル自体を調べます。同梱用の実行系は `SHIKI_BUNDLE` を公開し、直接生成の成果物は `maxDirectBytes`（1 MiB）を超えません。
- 標準出力がインタプリタと一致する。`http` では、二つのリクエストに対する `wasmtime serve` の応答を、インタプリタで `handle` を呼んだ結果と比べます。サーバーがアドレス以外を出力した場合も失敗です。
- 全体と各セクションのサイズが上限に収まる。
- すべての例、出力先、想定値がそろい、想定値を記録した後にソースが変わっていない。

サイズの上限は、想定値に 1% と 64 バイトの大きい方を足した値です。想定値のないセクションは 0 バイトとして扱います。想定値は固定なので、小さな増加が複数の PR で積み重なることはありません。上限以下のサイズは合格です。明らかに小さくなったときは、古い想定値が次の増加を隠すため、その旨を表示します。

ビルドは専用のフォルダーと固定のファイル名で行うため、パスとキャッシュは成果物に影響しません。`gzip` のサイズは zlib の版で変わるため、上限を設けずに記録だけします。

### 想定値の更新

1. どのセクションがなぜ増えたかを調べます。`--json` の記録に全セクションがあります。
2. `python3 -B scripts/bench_wasm.py --update-budgets` を実行します。
3. `budgets.json` の差分を確認し、理由を PR に書きます。

このコマンドは、出力の不一致、記録と矛盾するビルド、Stage 2 のない CLI、Stage 2 で生成できなくなった例を受け付けません。生成できなくなった状態を受け入れる場合は、該当する項目を手で編集し、`issue` か `note` を書きます。`tolerance` と `maxDirectBytes` の変更は、単独の PR で行います。

#### WASI の `bigint` と Rust の更新

CI の stable Rust が変わると、結合した exact リアクターだけで上限を超えることがあります。全体と各セクションにはそれぞれ通常の許容幅（1% または 64 バイトの大きい方）を適用します。[ADR 0435](../../specification/0435-wasm-cross-target-benchmark-harness.md) に実測値と上限を記載しています。

1. 同じソースとロックファイルを使い、更新前後の Rust でそれぞれ WASI 成果物と CLI を再構築します。`rustc -Vv`、`shiki_providers_exact.wasm` のサイズと SHA-256 を記録します。
2. 両方で `python3 -B scripts/bench_wasm.py --case bigint --check --json report.json` を実行し、別々に保存した結果のセクション差分を比較します。両 WASI 経路の `provider_linked` と出力一致を確認します。フル版への切り替わりやゲストの変更は別途調査します。
3. ツールチェーンによる差分を確認したら、新しい CLI で `python3 -B scripts/bench_wasm.py --case bigint --update-budgets` を実行し、該当する WASI の差分だけをレビューして `--check` を再実行します。許容幅と上限は維持します。

## 計測の内容

各サンプルは新しいプロセスで取ります。エンジンの起動は 20 回繰り返し、一回おきに順序を逆にします。記録には中央値、nearest-rank の p95、四分位範囲、すべてのサンプルが入ります。サンプルの欠落やエンジンの異常があれば失敗しますが、遅いことを理由に失敗することはありません。

| 名前 | `wasm`、`wasip2`（Wasmtime） | `wasm-gc`（Node） |
| --- | --- | --- |
| `build` | `shiki build --no-cache` を 5 回。`wasip2` ではコンポーネント化を含む | 同じ |
| `engineCompile` | `wasmtime compile` のプロセス全体 | 遅延コンパイルを切った、プロセス内の `WebAssembly.compile` |
| `coldPrecompiled` | コンパイル済みファイルの起動、インスタンス化、初回の実行 | 対象外 |
| `coldUncached` | コンパイルも含む同じ処理。`-C cache=n` | Node の既定の設定でのプロセス全体 |
| `instantiate` | 起動の時間に含まれる | ホストの準備と `WebAssembly.instantiate` |
| `firstRun` | `work` の初回の呼び出し | `main` の初回の呼び出し |
| `steady` | 予熱 10 回の後の 20 回 | 同じ |

- Wasmtime の時間は、同じ記録にある空のモジュールの時間と比べてください。小さなプログラムでは、プロセスの起動が大半を占めます。
- `engineCompile` の意味はエンジンによって違います。Wasmtime ではプロセス全体、Node では一回の呼び出しです。同じエンジンの中だけで比べてください。
- Wasmtime では、呼び出しごとに一行を出力する計測用プログラムで `work` を動かし、行の間隔を一つのサンプルにします。これは別の成果物なので、経路も検査します。
- 読み取りが遅れて二つの行が一度に届くと、最初の行がいつ出力されたかは分かりません。その場合は実行全体を捨て、20 回までやり直します。捨てた回数は記録に残り、20 回とも失敗すれば計測は失敗です。それより小さな遅れは検出できず、一つのサンプルが長く、次のサンプルが短くなります。呼び出しの前に毎回要求を待つ方式なら避けられますが、標準入力を読むには #638 の非同期コードが必要です。
- Node は関数を遅延コンパイルするため、`firstRun` にはその時間が入ります。予熱の後に V8 の最適化が続く場合もあります。
- `http` の起動時間は最初の応答までです。`firstRun` は最初のリクエスト、`steady` は同じ接続での以降のリクエストを表します。Wasmtime はリクエストごとにインスタンスを作ります。
- 最大メモリは、計測したプロセスの値を `wait4` で読みます。エンジンの分を含みます。
- `wasm-gc` のサイズに JavaScript ホストは含みません。コンポーネントの `Adapter` は Preview 1 のアダプター、`Wrapper` は `wit-component` が加える部分です。

異なる機種の時間は比較できません。[`wasm-perf.yml`](../../.github/workflows/wasm-perf.yml) は、成功した最新の `main` の実行から配布用の CLI を取得して毎週計測し、前回の記録と比べます。手動でも開始できます。

## 自己テスト

```sh
python3 -B scripts/test_bench_wasm.py
SHIKI_BENCH_WASM_CLI=target/release/shiki python3 -B scripts/test_bench_wasm.py Live
```

一つ目は、模擬のコンパイラとエンジンを使います。二つ目は重要な失敗を本物で確認します。対象は、サイズの増加、出力の不一致、偽の経路の記録を付けたインタプリタ同梱と Preview 1 モジュール、実際のフォールバック、異常終了する拒否、ファイルのないフォールバック、記録と異なる既知の出力、対応が済んだ未対応項目、モジュールを読み込めないエンジンです。
