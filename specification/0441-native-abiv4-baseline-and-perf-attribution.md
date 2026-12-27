# ADR 0441 — Native ABI v4 の性能基準と実行時間の帰属

2026-12-27、[#801](https://github.com/ks250206/shiki-lang/issues/801)。
[ADR 0433](0433-runtime-abi-v4.md) の Runtime / Slot ABI 4 を対象とする。
[計測表](../benchmarks/v013/baseline-abiv4.md) と
[サンプル・カウンター・ビルド情報](../benchmarks/v013/baseline-abiv4.json) を v0.13.0 の比較基準とする。

## 決定

[ADR 0368](0368-native-aot-default-no-fallback.md) の外部 11 件に加え、
構造体配列やオブジェクトグラフを多用する LangArena の `run.js` を全件報告する。
各タスクの倍率は 1 より大きいほど Shiki が遅い。異なる入力やタイマーを混ぜた
総合倍率は作らない。CPU 時間の根拠と、実装上の仮説を調べるための推定値を分ける。

### 未説明（計算時間）

`SHIKI_NATIVE_COUNTS=full` の別ビルドでカウンターを取得する。従来の重みを
仮の ns 単価として使う。実機で校正した所要時間ではない。各項の B はバイト数。

| 項目 | 推定 ns |
| --- | --- |
| frame_init | 12 × フレーム数 + 4 × フレーム初期化 B / 64 |
| cow_copy | 50 × CoW 回数 + 4 × 総コピー B / 64 |
| rc_traffic | 6 × (retain + release) |
| heap_alloc | 40 × 確保数 + 2 × ヒープ確保 B / 256 + ゼロ初期化 B / 64 |
| opcode_sync | 2 × opcode 数 + 3 × (sync + reload) |

CoW バイトは総コピーの内数。ヒープ確保量はフレーム用チャンクの推定分を
malloc から除き、calloc と realloc の要求量を加える。各推定値の合計を E、
同じ入力を計装なしで実行したプロセス経過時間を W ns とする。各項の比率は
`推定値 / max(E, W)`、`unexplained_compute` は `max(0, 1 − E/W)`。
E が W を超えたときだけ比例縮小し、`capped` と縮小前の E を保存する。
カウンターが欠ける場合や W が正の有限値でない場合は比率を出さない。
W が得られなくてもカウンターがあれば、`status` を `unmeasured` とし、
推定 ns に基づく主な項目の順位を残す。
残差は計算、起動、待機、計数対象外の処理、単価の誤差を含む。

`wasm_micro` は実測 130.968 ms、確保 18 回。ヒープの推定は 0.043%、
未説明は 99.956% となった。従来の「確保が約 98%」は推定項目内での構成比だった。
`counterEstimate`（外部表の `attribution`）と `perfRecord` を別に保持する。
後者は成功時だけシンボル別の self 比率を持つ。

## 計測と再現

- 対象は `fa6a13df6251954636cb64ee6a043391a466f421`。計測スクリプトの編集中に
  採取したため JSON の `gitDirty` は true。コンパイラとランタイムのソースは同じ。
  Linux x86_64、Ryzen 9 9955HX の 16 物理コアで実施。OS、ツール版、バイナリの
  SHA-256 は JSON に収録。比較用 ABI 3 は同じホストにあった release CLI と
  standalone Stage 2 を使用し、同じ LangArena ソースを再コンパイルした。
  旧版のビルド元コミットは未確認のため実行ファイルとブリッジのハッシュで識別する。
- 外部は CPU 12–15 で 1 回予熱後、両言語の順を交替して 3 回、経過時間の中央値。
  既定出力との一致を検査した。1BRC は既定の 10 万行だけを 11 件に含める。
  追加の 100 万行は同じ生成器の seed 42、全駅の `--full` 出力と行数を Go で照合した。
  SciMark は各実行が時間で反復数を決めるため、倍率には Go / Shiki の MFLOPS を使う。
  各回の composite の中央値と、個別カーネルの中央値の平均は一致するとは限らない。
  計装によって反復数も変わり得るため、SciMark のカウンターは参考値とする。
- LangArena は CPU 0–11 を 2 コアずつ 6 組に分け、各組で Shiki と Go を順に実行。
  Matmul::Single、T4、T8、T16 は最後に CPU 0–15 で 1 件ずつ実行した。
  結果ファイルの時刻と経過時間から復元した計測区間は 02:42:41–02:43:07 頃（JST）。
  CPU 12 の CSV::Parse の計数は全区間、CPU 13 の Compress::HuffDecode の計数は
  Single の途中（02:42:53 頃）まで重なった。16 コア中 1–2 コアが使用中で、
  特に T16 の並列効率の解釈には注意を要する。以下の再現手順では計数を後に分ける。
  組み込みの予熱後に各 1 回、
  内部時間とチェックサムを記録。プロセスの制限は予熱込みで 300 秒。
  完了分だけの内部時間比と、打ち切りを 300 秒とした両言語の全プロセス時間比の
  下限を併記する。別タスクや他のビルドも動く共有ホストであり、小差は再確認が必要。
  過去の 3.30 倍とはマシン、負荷、並列条件が揃わず、ABI 単独の効果は推定できない。

次の手順では、新しい作業ディレクトリ `$W` の直下に LangArena
(`d16f6f6`) と benchmarks-shiki (`5c9e6c6`) をそれぞれ同名でチェックアウトする。
`$OLD_CLI` と `$OLD_STAGE2` は ABI 3、`$S2` は現行の standalone Stage 2。
いずれも対応するブリッジを隣に置く。CPU 番号はこのホストの配置を前提とする。

```sh
ulimit -s 65536
export CARGO_BUILD_JOBS=8 RAYON_NUM_THREADS=4 SHIKI_DATA_THREADS=4
cargo build --locked --release -p shiki-cli -p shiki-providers -p shiki-host-providers
python3 -B scripts/bench_v013.py before --work "$W" --cli "$OLD_CLI" --stage2 "$OLD_STAGE2"
python3 -B scripts/bench_v013.py external --work "$W" --stage2 "$S2" &
external_pid=$!
python3 -B scripts/bench_v013.py arena --work "$W" --stage2 "$S2"
wait "$external_pid"
python3 -B scripts/bench_v013.py profile --work "$W" --stage2 "$S2"
python3 -B scripts/bench_v013.py report --work "$W" --stage2 "$S2"
```

## 結果と優先順位

外部 11 件の幾何平均は **4.12 倍**。1BRC 100 万行は Shiki 737.266 ms、
Go 25.984 ms（28.37 倍）。SciMark の composite は 563.72 対 2672.98 MFLOPS
（4.74 倍）。FFT 6.17 倍、SOR 1.67 倍、MonteCarlo 2.40 倍、
SparseMatMult 6.84 倍、LU 28.57 倍で、LU が突出した。

LangArena は 47/50 件でチェックサムが一致し、内部時間の幾何平均は
**14.23 倍**。全 50 件のプロセス時間比の幾何平均の下限は約 **17.45 倍**。
同一ホストでの ABI 3 → 4 の内部時間は Nbody が 137.861 → 43.816 秒、
TextRaytracer が 115.889 → 90.253 秒、Binarytrees::Arena が 34.935 → 12.976 秒。
最後のケースではピーク RSS も 580.4 → 53.2 MiB に減った。

NeuralNet、CacheSimulation、Maze::Generator は両版とも 300 秒で打ち切った。
[v0.12 baseline A](../benchmarks/v012/baseline-a.md) で打ち切られたのは
Maze::Generator のみで、NeuralNet と CacheSimulation は Ryzen 7 8745H で
それぞれ 290.402 秒、268.063 秒（予熱込みのプロセス経過時間）で完了した。
両計測で完了した **共通 47 件** の内部時間の対 Go 幾何平均は v0.12 の
**14.87 倍** から今回の **14.23 倍** に、全 50 件のプロセス時間比の下限は
**17.52 倍** から **17.45 倍** になった。旧計測は CPU 固定なしで逐次実行、
今回は Ryzen 9 9955HX で 6 組を並行実行しており、差を ABI 変更だけに帰属できない。

別の診断として `test.js` を各 3 回実行すると、NeuralNet、CacheSimulation、
Maze::Generator の中央値は ABI 3 → 4 の順に
0.320 → 0.401 秒、0.036 → 0.041 秒、0.443 → 0.437 秒だった。
この ABI 3 / 4 比較も CPU 0–5 で進行中の LangArena `run.js` と重なった。
小入力の NeuralNet と CacheSimulation の減速は単独実行で再確認を要する。
本入力での 3 件の改善有無は未確定である。

### 上位 15 件の裏付け

タイムアウトを先頭に置き、次に完了分の対 Go 倍率が大きい順で選ぶ。
今回は 15 件とも LangArena。Linux の perf 7.0.14 は
`kernel.perf_event_paranoid=4` の環境で全件 `perf record -e cycles:u` が
`Failure to open event 'cycles:u'`（終了 255）となった。設定は変更していない。
実測シンボルは 0 件。権限がある場合は `perf report --stdio --no-children`
で上位 5 シンボルを記録する。今回の記録試行は全件 `run.js`。
以降は計数に使えた入力を選び、perf 自体の時間切れでも `test.js` に切り替え、
実際の入力を `perfRecord.input` に残す。

代わりに 12 件で `run.js`、打ち切り 3 件で `test.js` のプロセス全体を計数した。
小入力では分母も同じ小入力で取り直した。一部の長い計数は外部計測終了後に
CPU 12–15 で先行実行し、最終順位が確定してから対象を照合した。
完了分で最大差の HuffDecode（262.31 倍）は確保 14,796 回に対し RC が
6,189,548,400 回。Calculator::Ast（169.36 倍）、CSV::Parse（101.67 倍）
が続き、CSV の RC も 9,073,449,755 回ある。回数だけで CPU 占有率は断定しない。

1. **#803** で SOR / LU の行の取り出しと CoW 後のゼロ初期化を確認する。
   SciMark 全体で CoW は 9,002,476 回、7,201,991,722 B。カーネル別の発生量は
   未分離。小入力でも Maze で 1,910,273,599 B、CacheSimulation で
   107,351,956 B の CoW があり、配列更新前の共有状態を確認する。
2. **#804** では db-benchmark（3.97 倍）の 6,000,583 回の確保を指標にする。
   短文字列の連結融合の前後で、入力生成とクエリ本体を別々に測る。
3. **#811** では k_nucleotide の確保 275,955 回に対する RC 11,290,603 回、
   1BRC 100 万行の RC 26,072,844 回を基準に、配列・部分ビュー・Map の
   読み取りで静的借用を広げる。HuffDecode と CSV でも RC 削減を確認する。
4. **#812** では Nbody（42.79 倍、CoW 27 B）、TextRaytracer（90.43 倍、
   CoW 34 B）、NeuralNet と LU で構造体配列の直接アクセス、CLIF のループ
   特殊化と境界検査を調べる。Nbody には 120,000,048 回の論理確保が残る。
   ABI 4 のインライン格納や再利用があるため、論理確保を malloc と同一視しない。
