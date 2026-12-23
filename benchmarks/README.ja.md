# ベンチマーク

[English](README.md) · **日本語**

[`scripts/bench_regression.py`](../scripts/bench_regression.py) は、Stage 2 Native Core について二つの別の問いに答える。

| | `check` | `record` |
| --- | --- | --- |
| 問い | 正しい経路を通り、正しい答えを出し、仕事の量が変わっていないか | 時間とメモリをどれだけ使うか |
| 実行 | すべての PR | 週 1 回、または手動 |
| 判定の材料 | 経路、出力、診断、カウンタ、サイズ | 交互に実行した結果の中央値 |
| 時計を読むか | 読まない。止まったプロセスを終わらせるときだけ使う | 読む |
| 機械が混んでいると失敗するか | しない | しない。「判定できない」と報告する |

規則とその理由は [ADR 0369](../specification/0369-phase14-benchmark-and-regression-policy.md)、最初の計測は [`regression/results/windows-x86_64.md`](regression/results/windows-x86_64.md)、Phase 14 のパスを無効にした場合との比較は [`windows-x86_64-passes.md`](regression/results/windows-x86_64-passes.md) にある。

## 実行

```sh
cargo build --release --locked -p shiki-cli
# Only for the cases that are measured, not gated: LangArena and the web server link these.
cargo build --release --locked -p shiki-providers -p shiki-host-providers
python3 scripts/selfhost_bootstrap.py --release --report target/bootstrap.json \
  --keep-stage2-standalone target/selfhost-bootstrap/standalone
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_DATA_THREADS=2

# The gate
python3 -B scripts/bench_regression.py check --json target/check.json

# Everything that this machine can measure
python3 -B scripts/bench_regression.py record --json target/record.json --markdown target/record.md

# Against an earlier revision, in the same run
python3 -B scripts/bench_regression.py record --baseline-cli OLD/shiki --baseline-stage2 OLD/stage2 \
  --baseline-revision SHA --fail-on-regression

# What single passes contribute, alone and together
python3 -B scripts/bench_regression.py record --case native/ --without slot-compression \
  --without slot-sync,value-ops --without slot-compression,composite-calls,slot-sync,value-ops,reuse
```

Windows では `python` と `stage2.exe` を使う。Stage 2 を埋め込んだ CLI なら `SHIKI_STAGE2_BIN` は要らない。`--case` は名前かグループで選ぶ。`record` では `cli-check`、`self-build`、`web` も指定できる。`check` は 3 件ずつ並行して調べる（`--jobs`）が、結果は変わらない。`record` は一つずつ計測するので、同時にほかの処理を動かさない。速いコアと遅いコアが混在する CPU では、`--cpus 0-15` で速いコアだけを使う。

## 対象

一覧は [`regression/suite.json`](regression/suite.json) にある。既存のスイートのプログラムと期待出力をそのまま使い、足りないものだけを加えた。

| グループ | 対象 | PR で検査 |
| --- | --- | --- |
| baseline | #598 の Slot、配列、ADT、`par_map` | する |
| direct calls、fixed ADT、SROA、reuse、values | #606、#609〜#611、#615〜#617 | する |
| SIMD | [`simd/`](simd) のスカラーのループ。`Simd[T, N]` を使うプログラムは Core の経路を通らない（#652） | する |
| practical | イテレータと整列（#658）、入れ子の更新（#659）、文字列（#660）、型付き JSON（#661） | する |
| diagnostics | トラップと型エラーを 1 件ずつ。文面と終了状態を完全に照合する | する |
| arrays、collections | `bench_arrays.py` と `bench_collections.py` の大きい入力 | 計測だけ |
| LangArena | 50 項目すべて。入力は**縮小版**の `test.js` | 計測だけ |
| web | Native のサーバーの `/plaintext` と `/json` | 計測だけ |

追加するときは、ソースと正確な出力を `suite.json` に書き、`update-budgets` を実行する。期待出力はインタープリターか別のプログラムから取り、Native の結果からは取らない。

## PR の検査

`check` は四つの判定を別々に出す。どれかが別の判定の代わりになることはない。

- **routes**（[#591](https://github.com/ks250206/shiki-lang/issues/591)）: `--pipeline core` と `auto` の両方が、`frontend == stage2`、`actualRoute == core` の記録をちょうど 1 件残す。フォールバックは 0 件で、両者は同じ実行ファイルを作る。記録がなければ合格ではなく失敗になる。
- **output**: どのプログラムも期待どおりに出力し、時間内に終わる。
- **diagnostics**: 文面、位置、コード、終了状態が完全に一致する。
- **structure**: 確保、retain、複製、Slot の読み書き、フレームのバイト数、実行ファイルの大きさ、Core の関数の数（Stage 2 のインスタンス数）が予算に収まる。確保したものはすべて解放する。

[`regression/budgets.json`](regression/budgets.json) は、環境ごとに固定した値を持つ。上限は予算 + 1% で、回数は 16、バイトは 4 KiB を最低の幅とする。予算は固定なので、小さな増加が複数の PR で積み重なることはない。計数用の実行ファイルは 2 回実行する。どちらも成功しなければならず、値が変わるカウンタがあればそれも失敗とする。`suite.json` の `scheduled` にある、複数のスレッドで計算するプログラムだけは、スケジュールに左右されない指標だけを調べる。

`--allow-missing-budget` は、予算のファイルがないか、その環境の項目がまだないときだけ使える。壊れたファイル、項目の足りないファイル、数値の場所に `null` や `NaN` があるファイルでは、これを付けても `check` はエラーで止まる。

### 失敗したとき

| 種類 | 意味 | 最初にすること |
| --- | --- | --- |
| `route_missing` | 記録がない、または 2 件以上ある | ビルドの異常終了を調べ、次に `SHIKI_PIPELINE_TRACE` へのほかの書き込みを調べる |
| `fallback`、`route_refused`、`wrong_frontend` | Stage 2 がプログラムを作らなかった、または検査しなかった | 理由を読む。速さに関係なく #591 の対応漏れである |
| `route_difference` | `core` と `auto` の結果が違う | 両方を `--save-temps` で比べる |
| `output_mismatch`、`execution_failed`、`diagnostic_mismatch` | 結果が誤っている | インタープリターで実行する。直るまで数値は見ない |
| `timeout` | ビルドか実行が `--timeout` を超えた | 単独で実行する。2 次の計算量に戻ったプログラムはここで見つかることが多い |
| `leak` | `alloc_count` と `free_count` が違う | [ADR 0348](../specification/0348-liveness-and-ownership.md) を見る |
| `structure_regression` | 予算より仕事が多い | 次の表を見る |
| `unstable` | 同じ実行ファイルの 2 回の実行でカウンタが違う | 時刻、アドレス、スレッドへの依存を探す。意図してスレッドを使うプログラムだけを `scheduled` に加える |
| `missing_metric` | カウンタか時間がない、または値が正しくない | ランタイムの `native_counts` を見る |
| `no_budget`、`stale_budget` | 対象かソースが新しい | `update-budgets` を実行する |
| `request_errors`（`record`） | 負荷の間に、サーバーが誤った応答をしたか、応答しなかった | 詳細にある URL と段階を見る。そのコンパイラの値はすべて捨てる |
| `invalid_sample`（`record`） | 時間か大きさが 0 | `native_measure.py` を見る。0 は計測できていない値である |
| `check_failed`（`record`） | `shiki check` がコンパイラのソースを拒んだ | 文面を読む。前の版が古すぎて今のソースを読めない場合もある |
| `no_fixed_point`（`record`） | Stage 2 が自分自身を再現しなかった | `--stage2` が今のソースから作ったものか確かめる |

| 増えた指標 | 見る場所 | 無効にして比べる方法 |
| --- | --- | --- |
| `frame_init_bytes` | Slot の割り当て（#609） | `SHIKI_OPT_DISABLE=slot-compression` |
| `frame_count` | フレームなしの呼び出し（#610） | `SHIKI_OPT_DISABLE=composite-calls` |
| `opcode_count`、`sync_count`、`reload_count` | ディスパッチと Slot の同期（#611） | `SHIKI_NATIVE_OPT_DISABLE=value-ops,slot-sync` |
| `alloc_count` | SROA（#615）、再利用（#617）、イテレータ（#658）、JSON（#661） | `SHIKI_OPT_DISABLE=escape-analysis` か `reuse`。イテレータと JSON は直接 lowering するので、切り替えはない |
| `alloc_count` を伴わない `requests` | 固定長 ADT の単一確保（#606） | なし |
| `retain_count`、`release_count` | 借用解析（#616） | `SHIKI_OPT_DISABLE=rc-elision` |
| `cow_count`、`cow_bytes`、`copy_bytes` | コンテナからの取り出し（#659）、文字列（#660） | コンテナは `SHIKI_OPT_DISABLE=rc-elision`。文字列にはない |
| `core_functions` | `std` か lowering の新しいインスタンス | `shiki build X --pipeline core --save-temps DIR` の `DIR/core.txt` を比べる |
| `binary_bytes` だけ | C ランタイムか C コンパイラ | 報告と `budgets.json` の `cc` |

原因がパスにあるなら、両方の版でそのパスを無効にすると差が消える。それ以外は `check --case NAME` で二分探索する。結果にノイズがないので、1 コミットにつき 1 回で足りる。

意図した増加は `update-budgets` で受け入れ、理由と `budgets.json` の差分を PR に書く。

## 計測

`record` は最初に PR と同じ検査をする。どれか一つのコンパイラでも失敗した対象は、時間も判定も載せない。その後は次のように測る。

- コンパイラ（アーム）ごとに実行ファイルを作る。`control` は現在のコンパイラをもう一度使うもので、同じもの同士の差が分かる。
- 1 周で全アームを 1 回ずつ実行し、順序は毎回変える。判定には周の中の比を使うので、一時的な遅れは全アームに等しくかかる。
- 比の中央値がしきい値を超え、95% 区間が 1 を含まないときだけ悪化とする。しきい値は、5% と、対照の幅の 2 倍の大きいほうである。対照の差が 15% を超えれば、差がどれほど小さくても「判定できない」とする。
- 遅く見えた対象はビルドからやり直し、2 回とも同じ結果のときだけ確定する。

一つの表には一種類の計測だけを載せる。種類、単位、入力、ターゲット、経路、スレッド数、キャッシュ、入力の規模のどれかが違う系列は比較しない。

| 種類 | 含むもの |
| --- | --- |
| `aot-run` | 実行ファイルの `main` |
| `aot-process` | プロセス全体と最大メモリ |
| `build-cold`、`build-warm` | 空のキャッシュでの `shiki build` と、その 2 回目 |
| `cli-check` | `shiki check compiler/main.shiki`。コードは生成しない。Stage 2 が最後まで検査したことをキャッシュで確かめる |
| `self-build` | Stage 2 が `selfhost_bootstrap.py --release` と同じ方法で Stage 3 を作る時間。両者は一致しなければならない |
| `web` | 1 秒あたりの要求数、p50、p99、エラー率 |

負荷をかける前に、サーバーは 6 件の要求に正確に答えなければならない。準備運転と負荷の間もすべての応答を照合する。1 件でも誤れば失敗とし、そのコンパイラの値は載せない。負荷の生成は Python で書いており、速いサーバーではこちらが上限になる。値はこの道具の中だけで比べる。絶対値には wrk と [`bench_web.py`](../scripts/bench_web.py) を使う。

`compare OLD.json NEW.json` は二つの報告を読む。構造の指標は正確なので、増えれば失敗する。時間の差は「`--baseline-cli` で測り直す」という合図にとどまる。別の日の 2 回の実行は何も証明しない。

報告に含まれないものは、理由とともに "Not measured" に載る。

## CI

次のジョブはまだ組み込んでいない。最初の部分を `ci.yml` の `scope` と `selfhost-bootstrap` に加え、最後の部分を `.github/workflows/native-perf.yml` として置く。

```yaml
      # ci.yml, job `scope`
      - run: python3 -B scripts/test_bench_regression.py

      # ci.yml, job `selfhost-bootstrap`, after "Verify Stage 2 native routes and outputs"
      - name: Check native routes, output and structural budgets
        env:
          SHIKI_STAGE2_BIN: ${{ github.workspace }}/target/selfhost-bootstrap/standalone/stage2
          SHIKI_DATA_THREADS: 2
        run: |
          mkdir -p target/native-perf
          # Remove --allow-missing-budget once budgets.json has linux-x86_64.
          python3 -B scripts/bench_regression.py check --allow-missing-budget --json target/native-perf/check.json
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7
        if: always()
        with:
          name: shiki-native-check
          path: target/native-perf/check.json
          if-no-files-found: ignore
```

`budgets.json` には計測した環境の値しかない。Linux の分は、最初の実行の `check.json` を取得して次を実行する。

```sh
python3 -B scripts/bench_regression.py update-budgets --report check.json
```

```yaml
# .github/workflows/native-perf.yml
name: Native timing
# Times never decide a pull request. The routes, output and structure are checked in ci.yml.
on:
  schedule:
    - cron: '47 18 * * 6'
  workflow_dispatch:
    inputs:
      baseline:
        description: Commit to compare with
        default: HEAD~20

permissions:
  contents: read

concurrency:
  group: native-perf

jobs:
  measure:
    runs-on: ubuntu-latest
    timeout-minutes: 180
    env:
      SHIKI_DATA_THREADS: 2
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
        with:
          fetch-depth: 0
      - run: rustup toolchain install stable --profile minimal
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
        with:
          cache-bin: false
      - name: Build both compilers
        env:
          BASELINE: ${{ inputs.baseline || 'HEAD~20' }}
        run: |
          git worktree add ../baseline "$(git rev-parse --verify "$BASELINE^{commit}")"
          for tree in . ../baseline; do
            # LangArena and the web server link the provider archives next to their compiler.
            (cd "$tree" && cargo build --release --locked -p shiki-providers -p shiki-host-providers &&
              python3 scripts/selfhost_bootstrap.py --release --report target/bootstrap.json \
                --keep-stage2-standalone target/selfhost-bootstrap/standalone)
          done
      - name: Measure
        env:
          SHIKI_STAGE2_BIN: ${{ github.workspace }}/target/selfhost-bootstrap/standalone/stage2
        run: |
          python3 -B scripts/bench_regression.py record --fail-on-regression \
            --baseline-cli ../baseline/target/release/shiki \
            --baseline-stage2 ../baseline/target/selfhost-bootstrap/standalone/stage2 \
            --baseline-revision "$(git -C ../baseline rev-parse HEAD)" \
            --json target/native-perf/record.json --markdown target/native-perf/record.md
      - if: always()
        run: cat target/native-perf/record.md >> "$GITHUB_STEP_SUMMARY" || true
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7
        if: always()
        with:
          name: shiki-native-perf
          path: target/native-perf
          if-no-files-found: ignore
          retention-days: 90
```

週 1 回の実行が失敗しても、ほかの作業は止まらない。報告を付けて issue を作り、対象と、遅くなった最初のコミットを書き、その最適化の issue（`suite.json` の `issues`）につなぐ。

## ほかの道具

| スクリプト | 対象 |
| --- | --- |
| [`bench_external.py`](../scripts/bench_external.py) | 12 本のプログラムと Go・CPython の比較、LangArena の `run.js`（[Phase 12](native/phase-12.ja.md)） |
| [`bench_web.py`](../scripts/bench_web.py) | wrk による TechEmpower |
| [`bench_wasm.py`](../scripts/bench_wasm.py) | WasmGC と WASI（[専用の検査](wasm/README.ja.md)） |
| [`bench_tensor.py`](../scripts/bench_tensor.py)、[`bench_parallel.py`](../scripts/bench_parallel.py) | Tensor のカーネル、スレッドの割り当て |
| [`bench_stage2_native.py`](../scripts/bench_stage2_native.py) | プログラムの一覧 1 件。この道具の部品 |

## 自己試験

```sh
python3 -B scripts/test_bench_regression.py
SHIKI_BENCH_REGRESSION_CLI=target/release/shiki python3 -B scripts/test_bench_regression.py Live
```

最初のコマンドにコンパイラは要らない。経路の欠落、フォールバック、誤った出力、単位の違い、終わらないビルドとプログラム、解放漏れ、確保の増加、30% の悪化、2 回目だけの異常終了、壊れた予算、正しい文面を出した後のコンパイラの異常終了を与え、それぞれが正しい名前で報告されることを確かめる。2 番目は主なものを本物のコンパイラで繰り返す。
