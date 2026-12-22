# WASI 0.3 評価用の試作（Issue #650）

[ADR 0356](../../../specification/0356-wasi-03-adoption-evaluation.md) の根拠を再現する。
WASI 0.3.0 の component で、非同期の呼び出しと取り消しを試す。
**Shiki のコンパイラと `--target wasip2` は使わず、変更もしない。**

| ファイル | 役割 |
| --- | --- |
| `async_cancel.wat` | 本体。呼び出し先と呼び出し元の 2 つの component を組み合わせたコマンド |
| `expected.txt` | 本体の標準出力 |
| `stackless_core.wat`、`stackless.wit` | コアモジュールと WIT から `wit-component` で component を作れるかを調べる入力 |
| `run.py` | 実行と検査。失敗するはずの変種も実行し、エラー文を照合する |
| `results/macos-arm64.json` | ADR に載せた結果の原本 |

## 最小の再現

必要なのは Wasmtime 48 以降だけである。CLI が WAT を直接読むため、他のツールもフラグも要らない。

```console
$ wasmtime run benchmarks/wasm/wasi03_eval/async_cancel.wat
concurrent: fast then slow, overlapped, cleanup 2323
cancel in flight: cancelled-before-returned, cleanup 123
cancel after return: returned, value kept, cleanup 23
cancel before start: cancelled-before-started, no cleanup
live frames: 0
```

各行の条件は component の中で検査する。1 つでも外れると `unreachable` でトラップし、終了コードは 0 にならない。
`cleanup` は後始末の順序で、1 は内側のタイマーの取り消し、2 と 3 は内側と外側の後始末を表す。
`concurrent` の `2323` は、2 つの task がそれぞれ 1 度だけ後始末をしたことを示す。

## 検査

```sh
python3 benchmarks/wasm/wasi03_eval/run.py
```

数秒で終わる。`PASS` で終了コード 0、期待と違えば `FAIL` で 1 になる。使える Wasmtime が `PATH` になければ
`SKIP` を表示して 0 で終わる。必ず実行したいときは `--require` を付ける。

## ADR の結果の再現

別の版は、公式の配布物を展開して指定する。

```sh
# https://github.com/bytecodealliance/wasmtime/releases （v48.0.12、v51.0.0、v52.0.0）
# https://github.com/bytecodealliance/wasm-tools/releases （v1.245.1、v1.264.0）
npm install --ignore-scripts @bytecodealliance/jco@1.44.0 @bytecodealliance/preview3-shim@0.15.1

python3 benchmarks/wasm/wasi03_eval/run.py \
  --wasmtime wasmtime --wasmtime wt48/wasmtime --wasmtime wt51/wasmtime --wasmtime wt52/wasmtime \
  --wasm-tools tools-1.245.1/wasm-tools --wasm-tools tools-1.264.0/wasm-tools \
  --jco node_modules/.bin/jco --json out.json
```

`wasm-tools` 1.245.1 は、このリポジトリが固定する `wit-component` 0.245.1 と同じ版である。
jco の結果は記録するだけで、合否に含めない。1.44.0 は 3 つ目の場面で止まる。

## 限界

- 待機時間を使う。1200 ms の上限に対して約 400 ms の余裕しかないため、負荷の高い環境では失敗しうる。
- `wasi:http`、`wasi:sockets`、`stream` の途中での取り消し、性能は試していない。
- 実行したのは macOS arm64 だけである。
- CI には組み込んでいない。
