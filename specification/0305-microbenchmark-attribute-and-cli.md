# ADR 0305 — @bench と shiki bench によるマイクロベンチマーク

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#453](https://github.com/ks250206/shiki-lang/issues/453)
- **前提** [ADR 0300](0300-self-hosted-test-bench-and-lsp.md) の計測手順を更新する。

## 計測単位

引数がなく Unit を返す非ジェネリック関数を `@bench` で指定する。テストのフックは実行しない。
`--filter TEXT` はモジュール名を含む修飾名の部分一致で、選択をコンパイルより先に行う。
Rust 版の従来の main 計測と `--suite arrays` は専用の出力形式を保つ。

ターゲットと関数の組ごとに、コンパイル、リンク、プロセスの起動、モジュールの初期化を終えてから計測する。
既定で 3 回の予備実行を行う。`--warmup N` は 0〜10000 を指定できる。
`--iterations N` は 1 サンプルの呼び出し数を 1〜10000 に固定する。
省略時は 1 回から開始し、単調時計で測ったバッチの時間が 0.5 ms 以上になるまで
約 1 ms を目標に 2〜16 倍ずつ増やす。上限は 100 万回。予備実行と調整は集計しない。
同じプロセスで 10 バッチを測り、各経過時間を反復数で割る。呼び出し、ランタイムの準備や
非同期処理の待機など反復内のコストは含む。副作用も毎回生じるため、信頼できる入力だけを使う。

## 最適化と実行系

`import std.bench` の `bench.black_box[T](x: T) -> T` は値をそのまま返す。
入力と計算結果を両方通すと定数畳み込みや未使用結果の除去を抑えられる。
評価器は引数を評価し、Cranelift は別関数を呼び出す。Rust 出力は `std::hint::black_box`、
JS はモジュール内の WeakMap への書き込み、WasmGC は型別の可変グローバルへの書き込みを使う。
最適化の抑制は実行系に依存し、命令列や一定時間での実行を保証しない。

Rust 版の既定は interpreter。`--target interpreter,jit,native,wasm,wasm-gc,js` のように
列挙すると指定順に実行する。未対応のプログラムはエラーにする。
Stage 1/2 の既定は native で、専用の C 起動コードが単調時計を読み、バッチごとの経過時間を返す。
他のターゲットや比較には同じディレクトリの Rust 版 shiki または `SHIKI_BENCH_DRIVER` で指定した実行ファイルを使う。

## レポート

`--format json` は schemaVersion 1、target（指定順のカンマ区切り）、benchmarks 配列を返す。
各行は target、name、warmup、iterations、samples（サンプル数）、minNs、meanNs、medianNs、
p95Ns、maxNs、opsPerSec を持つ。中央値は中央 2 値の平均、p95 は昇順の 95% 切り上げ順位
（10 件では最大値）、秒間実行回数は 10⁹ / meanNs。
`--baseline FILE.json` は target と name が一致した行に baselineMedianNs、
deltaPercent（中央値の変化率）、regression（増加時に true）を加える。
一致しない行は比較しない。変化率は参考値であり、有意差の判定や終了コードの変更は行わない。
